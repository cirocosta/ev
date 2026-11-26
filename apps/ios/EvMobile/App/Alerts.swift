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
    /// The pairing each address's notices belong to, and the stream
    /// followed there now. A frame of any other stream at the address,
    /// such as one queued before its machine was removed or paired again,
    /// is dropped (#1541).
    @ObservationIgnored private var pairings: [URL: Endpoint] = [:]
    @ObservationIgnored private var streams: [URL: Int] = [:]
    @ObservationIgnored private var begun = 0
    /// The session on screen, if any: nothing is shown for it.
    @ObservationIgnored private(set) var onScreen: SessionRef?

    /// Follows one machine's notifications until canceled, reading them
    /// off the main actor. The fold outlives it: following the same
    /// pairing again, as the app returns to the front, raises only what
    /// is new since.
    func follow(_ client: EvClient) async {
        let server = client.endpoint.baseURL
        let stream = begin(client.endpoint)
        await withTaskGroup(of: Void.self) { group in
            group.addTask {
                for await frame in client.notices() {
                    await self.apply(frame, from: server, stream: stream)
                }
            }
        }
    }

    /// Starts a stream of `endpoint`'s and gives the number its frames
    /// carry. Another pairing at the address is retired first.
    func begin(_ endpoint: Endpoint) -> Int {
        adopt(endpoint)
        begun += 1
        streams[endpoint.baseURL] = begun
        return begun
    }

    /// Keeps the notices of `endpoints`, the machines paired now, and
    /// retires every other pairing's: a machine removed, or paired again
    /// under another token.
    func retain(_ endpoints: [Endpoint]) {
        let paired = Set(endpoints.map(\.baseURL))
        for server in pairings.keys where !paired.contains(server) {
            retire(server)
            pairings[server] = nil
        }
        endpoints.forEach(adopt)
    }

    private func adopt(_ endpoint: Endpoint) {
        let server = endpoint.baseURL
        if let known = pairings[server], known != endpoint {
            retire(server)
        }
        pairings[server] = endpoint
    }

    /// Forgets what an address's old pairing raised: its fold, its
    /// stream, its banner and the ask a link left for it. Another
    /// machine's are left as they are.
    private func retire(_ server: URL) {
        folds[server] = nil
        streams[server] = nil
        if shown?.server == server {
            shown = nil
        }
        if asked?.server == server {
            asked = nil
        }
    }

    /// Folds a frame of `stream`, unless that stream is no longer the one
    /// followed at `server`.
    func apply(_ frame: NoticeFrame, from server: URL, stream: Int) {
        guard streams[server] == stream else { return }
        // folded in place: a copy taken out and put back would copy every
        // slot, and the growing record of what was raised, on each frame.
        let raised = folds[server, default: NoticeFold()].apply(frame)
        // the server lists notices newest first, and the fold keeps that
        // order: the first not on screen is the newest.
        if let newest = raised.first(where: { SessionRef(server: server, id: $0.session) != onScreen }) {
            shown = Alert(server: server, notice: newest)
        } else if let shown, shown.server == server,
                  folds[server]?.waits(shown.notice.id, state: shown.notice.state) != true
        {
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
