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
    /// The life of the session the person chose to archive, kept through
    /// every question that follows, so a confirmation never reaches a
    /// session made since under the same id (#1564).
    @State private var selectedLife: String?
    /// The turn changed after the person was asked: the question says so.
    @State private var movedOn = false
    /// Subagents still run: the person is asked to let the archive stop
    /// them, for the life and turn of the attempt that found them.
    @State private var blocked: Blocked?

    /// An attempt that subagents blocked: whom to stop, and the turn it
    /// agreed to stop, empty for a session it found idle.
    struct Blocked {
        let stop: StopChildren
        let turn: String
    }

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
                // the session archived is the one the feed shows, not
                // whatever the id names by the time metadata arrives.
                let feed = model.transcript.incarnation
                switch Self.archiveLife(feed: feed, replayed: model.replayed, info: model.info) {
                case let .life(life):
                    selectedLife = life
                case let .refused(why):
                    model.error = ErrorText(summary: why)
                    Task { await model.refreshInfo() }
                    return
                }
                // a turn already seen running is asked about at once; the
                // server is asked again either way before anything stops.
                if model.state.isRunning {
                    agreedTurn = model.info?.turn
                    movedOn = false
                    confirming = true
                } else {
                    // a new attempt: an answer to an older question is not
                    // consent to this one.
                    agreedTurn = nil
                    archive(stoppingTurn: false, turn: nil)
                }
            }
            .disabled(archiving)
            // the turn shown when the menu was drawn: a later stream update
            // must not retarget the stop.
            if let stop = model.state.stopCommand {
                Button("Stop Turn", systemImage: "stop.circle", role: .destructive) {
                    Task { await model.run(stop) }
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
        .modifier(ArchiveQuestions(
            confirming: $confirming, movedOn: movedOn, blocked: $blocked,
            stopTurn: { archive(stoppingTurn: true, turn: agreedTurn) },
            stopChildren: { blocked in
                let (stopping, turn) = Self.confirmation(blocked)
                archive(stoppingTurn: stopping, turn: turn, children: blocked.stop)
            },
            cancel: { agreedTurn = nil }
        ))
    }

    /// How a confirmed stop of subagents archives: with the turn of the
    /// attempt that found them, not one asked about before, so a session
    /// found idle sends the idle precondition.
    nonisolated static func confirmation(_ blocked: Blocked) -> (stoppingTurn: Bool, turn: String?) {
        blocked.turn.isEmpty ? (false, nil) : (true, blocked.turn)
    }

    /// What the page may archive: the life its feed shows, read from the
    /// journal's first record (#1564). Not before the replay names it, and
    /// not when the session's metadata names another life of the id. An
    /// older session, with no life in either, archives as before (nil).
    enum ArchiveLife: Equatable {
        case life(String?)
        case refused(String)
    }

    nonisolated static func archiveLife(feed: String, replayed: Bool, info: SessionInfo?) -> ArchiveLife {
        guard replayed, let info else { return .refused("This session is still loading. Try again in a moment.") }
        if feed.isEmpty {
            return info.incarnation.isEmpty ? .life(nil) : .refused(replacedMessage)
        }
        return info.incarnation == feed ? .life(feed) : .refused(replacedMessage)
    }

    /// Why nothing was archived: the id now names another session.
    nonisolated static let replacedMessage = "Not archived: this is a new session under the same name."

    /// Why an older session's subagents cannot be stopped with its archive.
    nonisolated static func legacyMessage(_ n: Int) -> String {
        "\(count(max(n, 1))) still running. Stop them from the session first, then archive."
    }

    /// Why an archive asks to stop subagents first.
    nonisolated static func blockedMessage(_ n: Int) -> String {
        "\(count(n)) still running. Archiving stops them first."
    }

    /// "1 subagent", "3 subagents".
    nonisolated static func count(_ n: Int) -> String {
        n == 1 ? "1 subagent" : "\(n) subagents"
    }

    /// Archives the session and leaves it. A refusal keeps the page open
    /// with the reason; a session that closed with a problem is left all
    /// the same, and the list says what the problem was.
    private func archive(stoppingTurn: Bool, turn: String?, children: StopChildren? = nil) {
        guard !archiving else { return }
        archiving = true
        let (client, id, guards) = (model.client, model.id, guards)
        let life = sessions?.guardsLife(for: client.endpoint.baseURL)
        let ref = SessionRef(server: client.endpoint.baseURL, id: id)
        // the session chosen when Archive was tapped: by now the page may
        // show a replacement made under the same id (#1564, #1565).
        let meant = children?.incarnation ?? selectedLife
        Task {
            defer { archiving = false }
            do {
                let outcome = try await Self.archive(meaning: meant, at: ref, in: sessions) {
                    try await client.archive(
                        id, stoppingTurn: stoppingTurn, turn: turn, guards: guards, stopping: children,
                        incarnation: meant, guardsIncarnation: life
                    )
                }
                switch outcome {
                case let .wouldStopTurn(turn):
                    // a turn is under way, running or waiting on a person: ask.
                    agreedTurn = turn
                    movedOn = false
                    confirming = true
                case .replaced:
                    agreedTurn = nil
                    model.error = ErrorText(summary: Self.replacedMessage)
                case .turnMoved:
                    // nothing was archived: ask again about the turn there
                    // now, only for the same life of the session.
                    await model.refreshInfo()
                    if let info = model.info, info.incarnation == selectedLife, info.hasActiveTurn {
                        agreedTurn = info.turn
                        movedOn = true
                        confirming = true
                    } else {
                        agreedTurn = nil
                        model.error = "Not archived: the session changed. Try again."
                    }
                case let .childrenRunning(running, incarnation, turn):
                    // nothing was archived: ask to stop them with it, or say
                    // why that cannot be offered for an older session.
                    if incarnation.isEmpty || running.isEmpty {
                        model.error = ErrorText(summary: Self.legacyMessage(running.count))
                    } else {
                        blocked = Blocked(
                            stop: StopChildren(incarnation: incarnation, children: running.map(\.id)), turn: turn
                        )
                    }
                case .done, .doneWith:
                    dismiss() // the lists heard of it in `archive`.
                }
            } catch {
                model.error = ErrorText(error)?.of("Could not archive the session")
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

    /// The incarnation an archive is meant for: the one whose subagents
    /// the person agreed to stop, or else the one on the page.
    nonisolated static func meant(_ info: SessionInfo?, stopping: StopChildren?) -> String? {
        stopping?.incarnation ?? info?.incarnation
    }

    /// Sends an archive and, once done, takes the incarnation `meant` out
    /// of the lists, with any problem the server reported after closing it.
    static func archive(
        meaning meant: String?, at ref: SessionRef, in sessions: SessionsModel?,
        _ send: () async throws -> Archived
    ) async throws -> Archived {
        let outcome = try await send()
        switch outcome {
        case .done: sessions?.archived(ref, incarnation: meant)
        case let .doneWith(problem): sessions?.archived(ref, incarnation: meant, problem: problem)
        case .wouldStopTurn, .turnMoved, .childrenRunning, .replaced: break
        }
        return outcome
    }
}

/// The questions an archive asks before it stops anything: a turn under
/// way, or one that started since the person looked; subagents still
/// running. The session's menu asks them, and the gallery shows them.
struct ArchiveQuestions: ViewModifier {
    @Binding var confirming: Bool
    let movedOn: Bool
    @Binding var blocked: SessionMenu.Blocked?
    let stopTurn: () -> Void
    let stopChildren: (SessionMenu.Blocked) -> Void
    let cancel: () -> Void

    func body(content: Content) -> some View {
        content
            .confirmationDialog("Archive this session?", isPresented: $confirming, titleVisibility: .visible) {
                Button("Stop Turn and Archive", action: stopTurn)
                Button("Cancel", role: .cancel, action: cancel)
            } message: {
                Text(movedOn
                    ? "Another turn started since you looked. Archiving stops it."
                    : "A turn is under way. Archiving stops it.")
            }
            .confirmationDialog(
                "Stop subagents and archive?", isPresented: Binding { blocked != nil } set: {
                    if !$0 {
                        blocked = nil
                    }
                },
                titleVisibility: .visible, presenting: blocked
            ) { blocked in
                Button("Stop \(SessionMenu.count(blocked.stop.children.count)) and Archive", role: .destructive) {
                    stopChildren(blocked)
                }
                Button("Cancel", role: .cancel, action: cancel)
            } message: { blocked in
                Text(SessionMenu.blockedMessage(blocked.stop.children.count))
            }
    }
}
