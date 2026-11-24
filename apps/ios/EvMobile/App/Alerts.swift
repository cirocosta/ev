import EvKit
import Foundation
import Observation
import SwiftUI

/// Tells the person when a session other than the one on screen waits on
/// them: follows each machine's notifications while the app is active
/// and shows the newest question or approval as a banner. The streams
/// read and decode off the main actor; each frame costs it a fold into a
/// dictionary, and only a banner shown or taken away is published, so a
/// frame redraws nothing beneath.
@MainActor @Observable
final class Alerts {
    /// A question or approval of one session, on one machine.
    struct Alert: Identifiable, Equatable {
        let server: URL
        let notice: Notice

        var id: String {
            server.absoluteString + "\u{0}" + notice.id + "\u{0}" + notice.state
        }

        var ref: SessionRef {
            SessionRef(server: server, id: notice.session)
        }

        var link: SessionLink {
            SessionLink(server: server, id: notice.session, ask: notice.ask)
        }
    }

    /// The banner on screen.
    private(set) var shown: Alert?
    /// A question or approval a link asked to open, until the session's
    /// page has taken it.
    private(set) var asked: SessionLink?
    /// Each machine's stream, folded.
    @ObservationIgnored private var folds: [URL: NoticeFold] = [:]
    /// The session on screen, if any: nothing is shown for it.
    @ObservationIgnored private(set) var onScreen: SessionRef?

    /// Follows every machine's notifications until canceled. The folds
    /// outlive it: following again, as the app returns to the front,
    /// raises only what is new since.
    func follow(_ clients: [EvClient]) async {
        await withTaskGroup(of: Void.self) { group in
            for client in clients {
                let server = client.endpoint.baseURL
                group.addTask {
                    for await frame in client.notices() {
                        await self.apply(frame, from: server)
                    }
                }
            }
        }
    }

    func apply(_ frame: NoticeFrame, from server: URL) {
        var fold = folds[server] ?? NoticeFold()
        let raised = fold.apply(frame)
        folds[server] = fold
        if let newest = raised.last(where: { SessionRef(server: server, id: $0.session) != onScreen }) {
            shown = Alert(server: server, notice: newest)
        } else if let shown, shown.server == server, !fold.waits(shown.notice.id, state: shown.notice.state) {
            // answered elsewhere, or withdrawn: nothing to tell.
            self.shown = nil
        }
    }

    func dismiss() {
        shown = nil
    }

    /// A session's page came to the front; a banner for it goes.
    func appeared(_ ref: SessionRef) {
        onScreen = ref
        if shown?.ref == ref {
            shown = nil
        }
    }

    /// A session's page left. Pages come and go in either order as one
    /// is pushed over another: only the one recorded is forgotten.
    func disappeared(_ ref: SessionRef) {
        if onScreen == ref {
            onScreen = nil
        }
    }

    /// Keeps what a link asks the session's page to open.
    func ask(_ link: SessionLink) {
        asked = link.ask == nil ? nil : link
    }

    /// What was asked of the session `ref`, handed over once.
    func take(for ref: SessionRef) -> SessionLink.Ask? {
        guard let asked, asked.server == ref.server, asked.id == ref.id else { return nil }
        self.asked = nil
        return asked.ask
    }
}

/// Opens what a link or banner asked of this session's page: the
/// question it names, as soon as the session's state has it. The page may
/// appear before its events arrive, so the ask is held until then. An
/// approval needs nothing opened: the page shows it in its bar.
struct AskedOpen: ViewModifier {
    let model: SessionModel
    @Binding var answering: Question?
    @Environment(Alerts.self) private var alerts: Alerts?
    /// The question asked for, until the state has it.
    @State private var wanted: String?

    func body(content: Content) -> some View {
        content
            .onAppear(perform: take)
            .onChange(of: alerts?.asked) { take() }
            .onChange(of: model.state.pendingQuestion?.id) { open() }
    }

    private func take() {
        let ref = SessionRef(server: model.client.endpoint.baseURL, id: model.id)
        guard case let .question(id)? = alerts?.take(for: ref) else { return }
        wanted = id
        open()
    }

    private func open() {
        guard let wanted, let question = model.state.pendingQuestion, question.id == wanted else { return }
        answering = question
        self.wanted = nil
    }
}
