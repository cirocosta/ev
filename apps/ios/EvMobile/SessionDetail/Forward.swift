import EvKit
import SwiftUI

/// What one session said, on its way to another.
struct Forwarded: Identifiable {
    let id = UUID()
    /// The turn that said it: one answer has one delivery under way.
    let turn: String
    let text: String
    /// The session that said it: it is not offered as a place to send to.
    let from: String
    /// The start of the answer as plain words, made once: a sheet redraws
    /// with every letter of a note, and an answer can be long.
    let preview: String

    init(turn: String, text: String, from: String) {
        self.turn = turn
        self.text = text
        self.from = from
        preview = String(inlineMarkdown(String(text.prefix(400))).characters)
    }

    /// The message the other session gets: the person's note, then the
    /// words as they were said.
    static func message(note: String, text: String) -> String {
        let note = note.trimmingCharacters(in: .whitespacesAndNewlines)
        return note.isEmpty ? text : note + "\n\n" + text
    }
}

extension EnvironmentValues {
    /// Opens the sheet that hands an answer to another session; nil where
    /// there is none to open.
    @Entry var forwardAnswer: (@MainActor (Forwarded) -> Void)?
}

/// Deliveries of answers to other sessions. They belong to the app, not to
/// the sheet that started them: closing the sheet neither stops one nor
/// forgets it, and one whose delivery is unknown can only be sent again as
/// itself, the same words under the same id, to the same session.
@MainActor @Observable
final class Forwards {
    struct Attempt: Identifiable, Equatable {
        /// The input id, made once.
        let id: String
        let turn: String
        let to: SessionRef
        /// The session and its machine, in words.
        let place: String
        let text: String
        var state: State
        /// An attempt ended without the server's word; a refusal after
        /// that proves nothing.
        var uncertain = false
    }

    enum State: Equatable {
        case sending
        /// The server may hold it or not.
        case unconfirmed(String)
        /// Another client controls the session. Nothing was recorded, and
        /// control is taken only if the person says so.
        case needsControl
    }

    typealias Submit = @MainActor (SessionRef, Command) async throws -> Void

    private(set) var attempts: [Attempt] = []
    /// Why the last attempt was refused, in words.
    var refusal: String?
    /// Counts deliveries, for whoever watches for one.
    private(set) var delivered = 0
    @ObservationIgnored private let submit: Submit

    init(submit: @escaping Submit) {
        self.submit = submit
    }

    /// The delivery under way for the answer of `turn`, if any.
    func attempt(forTurn turn: String) -> Attempt? {
        attempts.first { $0.turn == turn }
    }

    /// Starts a delivery, unless the answer already has one under way.
    @discardableResult
    func send(_ text: String, turn: String, to: SessionRef, place: String) -> Task<Void, Never>? {
        guard attempt(forTurn: turn) == nil else { return nil }
        refusal = nil
        let attempt = Attempt(id: EvID.make(), turn: turn, to: to, place: place, text: text, state: .sending)
        attempts.append(attempt)
        return Task { await deliver(attempt.id, claiming: false) }
    }

    /// Sends the same attempt again; `claiming` takes control of the
    /// session first, which only the person can ask for.
    @discardableResult
    func retry(_ id: String, claiming: Bool = false) -> Task<Void, Never>? {
        guard let i = attempts.firstIndex(where: { $0.id == id }), attempts[i].state != .sending else { return nil }
        attempts[i].state = .sending
        return Task { await deliver(id, claiming: claiming) }
    }

    /// Forgets an attempt: one that recorded nothing, or one the person
    /// gives up on knowing it may have arrived.
    func drop(_ id: String) {
        attempts.removeAll { $0.id == id && $0.state != .sending }
    }

    private func deliver(_ id: String, claiming: Bool) async {
        guard let attempt = attempts.first(where: { $0.id == id }) else { return }
        do {
            if claiming {
                try await submit(attempt.to, .claimControl)
            }
            // queued: it waits its turn when the session is at work.
            try await submit(attempt.to, .submit(id: attempt.id, text: attempt.text, mode: .queue))
            attempts.removeAll { $0.id == id }
            delivered += 1
        } catch {
            guard let i = attempts.firstIndex(where: { $0.id == id }) else { return }
            let refused = (error as? EvError)?.isRefusal == true && !attempts[i].uncertain
            if refused, (error as? EvError)?.code == "not_controller" {
                attempts[i].state = .needsControl
            } else if refused {
                attempts.remove(at: i)
                refusal = "Not sent to \(attempt.place): \(error.localizedDescription)"
            } else {
                attempts[i].uncertain = true
                attempts[i].state = .unconfirmed(error.localizedDescription)
            }
        }
    }
}

/// Hands an answer to another session: a review to the session that wrote
/// the change, a plan to the one that will carry it out.
struct ForwardSheet: View {
    let forwarded: Forwarded
    @Environment(SessionsModel.self) private var sessions
    @Environment(\.dismiss) private var dismiss
    @State private var note = ""

    var body: some View {
        let forwards = sessions.forwards
        let attempt = forwards.attempt(forTurn: forwarded.turn)
        NavigationStack {
            List {
                if let attempt {
                    Delivery(attempt: attempt, forwards: forwards)
                } else {
                    Section {
                        TextField("Add a note", text: $note, axis: .vertical)
                            .lineLimit(1 ... 4)
                            .accessibilityIdentifier("forward-note")
                        Text(forwarded.preview)
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                            .lineLimit(3)
                    }
                    .listRowBackground(Theme.raised)
                    Section {
                        ForEach(targets, id: \.ref) { session in
                            Button { send(to: session) } label: {
                                SessionRow(session: session, showsMachine: sessions.machines.count > 1)
                                    .contentShape(.rect)
                            }
                            .buttonStyle(.plain)
                            .accessibilityIdentifier(session.displayTitle)
                            .listRowBackground(Theme.raised)
                        }
                    } header: {
                        Text("Send to")
                    } footer: {
                        if let refusal = forwards.refusal {
                            Text(refusal).foregroundStyle(Theme.failed)
                        } else if targets.isEmpty {
                            Text("No other session to send to.")
                        }
                    }
                }
            }
            .scrollContentBackground(.hidden)
            .background(Theme.background)
            .navigationTitle("Send to Session")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(attempt == nil ? "Cancel" : "Close") { dismiss() }
                }
            }
            .animation(.smooth, value: attempt?.state)
            .sensoryFeedback(.success, trigger: forwards.delivered)
            .onChange(of: forwards.delivered) { dismiss() }
        }
        .presentationDetents([.medium, .large])
    }

    private var targets: [SessionInfo] {
        sessions.sessions.filter { $0.id != forwarded.from && $0.ref != nil }
    }

    private func send(to session: SessionInfo) {
        guard let ref = session.ref else { return }
        let machine = sessions.machines.count > 1 && !session.machine.isEmpty ? " on \(session.machine)" : ""
        sessions.forwards.send(
            Forwarded.message(note: note, text: forwarded.text),
            turn: forwarded.turn, to: ref, place: "“\(session.displayTitle)”\(machine)"
        )
    }
}

/// A delivery under way: where it goes, how it stands, and the only things
/// that can be done with it as it stands.
private struct Delivery: View {
    let attempt: Forwards.Attempt
    let forwards: Forwards

    var body: some View {
        Section {
            switch attempt.state {
            case .sending:
                HStack(spacing: 10) {
                    ProgressView()
                    Text("Sending to \(attempt.place)")
                }
            case let .unconfirmed(why):
                VStack(alignment: .leading, spacing: 4) {
                    Text("Delivery unconfirmed").font(.headline)
                    Text(
                        "\(why) It may have reached \(attempt.place). "
                            + "Trying again sends the same message, which arrives once."
                    )
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                }
                Button("Try Again") { forwards.retry(attempt.id) }
                Button("Give Up", role: .destructive) { forwards.drop(attempt.id) }
            case .needsControl:
                VStack(alignment: .leading, spacing: 4) {
                    Text("Another client controls the session").font(.headline)
                    Text("Nothing was sent to \(attempt.place). Sending takes control from the other client.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
                Button("Take Control and Send") { forwards.retry(attempt.id, claiming: true) }
                Button("Don't Send", role: .cancel) { forwards.drop(attempt.id) }
            }
        }
        .listRowBackground(Theme.raised)
    }
}
