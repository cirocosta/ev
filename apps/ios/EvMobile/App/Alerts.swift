import EvKit
import Foundation
import Observation
import SwiftUI

/// Tells the person when a session other than the one on screen waits on
/// them: follows each machine's notifications while the app is active
/// and shows a question as a banner. A banner stays put
/// while others arrive, which wait behind it, so a banner VoiceOver
/// focuses is not taken from under it (#1407). The streams
/// read and decode off the main actor; each frame costs it a fold into a
/// dictionary, and only a banner shown or taken away is published, so a
/// frame redraws nothing beneath.
@MainActor @Observable
final class Alerts {
    /// A question of one session, on one machine.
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
    /// Banners that still wait behind the one shown, oldest first; the
    /// newest is shown next. Bounded: Needs you lists every one.
    @ObservationIgnored private var queued: [Alert] = []
    private static let queueLimit = 8
    /// A question a link asked to open, until the session's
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

    /// A change of API ends the stream without removing the pairing.
    func stopFollowing(_ endpoint: Endpoint) {
        guard pairings[endpoint.baseURL] == endpoint else { return }
        retire(endpoint.baseURL)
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
        queued.removeAll { $0.server == server }
        if shown?.server == server {
            shown = nil
        }
        if asked?.server == server {
            asked = nil
        }
        advance()
    }

    /// Folds a frame of `stream`, unless that stream is no longer the one
    /// followed at `server`.
    func apply(_ frame: NoticeFrame, from server: URL, stream: Int) {
        guard streams[server] == stream else { return }
        // folded in place: a copy taken out and put back would copy every
        // slot, and the growing record of what was raised, on each frame.
        let raised = folds[server, default: NoticeFold()].apply(frame)
        // answered elsewhere, or withdrawn: nothing to tell.
        queued.removeAll { $0.server == server && !waits($0) }
        if let shown, shown.server == server, !waits(shown) {
            self.shown = nil
        }
        // the server lists notices newest first, and the fold keeps that
        // order: queued oldest first, the newest is shown next.
        for notice in raised.reversed() where SessionRef(server: server, id: notice.session) != onScreen {
            enqueue(Alert(server: server, notice: notice))
        }
        advance()
    }

    private func waits(_ alert: Alert) -> Bool {
        folds[alert.server]?.waits(alert.notice.id, state: alert.notice.state) == true
    }

    private func enqueue(_ alert: Alert) {
        // a slot's newer state replaces its older one.
        queued.removeAll { $0.server == alert.server && $0.notice.id == alert.notice.id }
        queued.append(alert)
        if queued.count > Self.queueLimit {
            queued.removeFirst(queued.count - Self.queueLimit)
        }
    }

    /// Shows the newest waiting banner when none is on screen.
    private func advance() {
        guard shown == nil, let next = queued.popLast() else { return }
        shown = next
    }

    /// Puts away the banner `id`, and shows the next one waiting. A late
    /// timer or tap of a banner already replaced leaves the new one.
    func dismiss(_ id: Alert.ID) {
        guard shown?.id == id else { return }
        shown = nil
        advance()
    }

    /// Takes the banner `id` for a tap: its link when it is still the one
    /// shown, else nil. A tap captured from a banner since replaced, or
    /// answered elsewhere, opens nothing and leaves the banner on screen.
    func activate(_ id: Alert.ID) -> SessionLink? {
        guard let alert = shown, alert.id == id else { return nil }
        dismiss(id)
        return alert.link
    }

    /// A session's page came to the front; a banner for it goes.
    func appeared(_ ref: SessionRef) {
        onScreen = ref
        queued.removeAll { $0.ref == ref }
        if shown?.ref == ref {
            shown = nil
            advance()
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
/// appear before its events arrive, so the ask is held until then.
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
