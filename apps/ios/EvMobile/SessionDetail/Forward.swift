import EvKit
import SwiftUI

/// One answer: a turn of one session on one server. A fork copies its
/// history, turn ids and all, so a turn's id alone does not say whose
/// answer it is; and a session's id means nothing on another server.
struct AnswerRef: Hashable {
    let session: SessionRef
    let turn: String
}

/// What one session said, on its way to another.
struct Forwarded: Identifiable {
    let id = UUID()
    /// Which answer: one answer has one delivery under way, and its
    /// session is not offered as a place to send to.
    let answer: AnswerRef
    let text: String
    /// The start of the answer as plain words, made once: a sheet redraws
    /// with every letter of a note, and an answer can be long.
    let preview: String

    init(answer: AnswerRef, text: String) {
        self.answer = answer
        self.text = text
        preview = String(inlineMarkdown(String(text.prefix(400))).characters)
    }

    /// Where an answer can go: every other session. The same id on
    /// another server is another session.
    static func targets(
        among sessions: [SessionInfo], from source: SessionRef, matching query: String = ""
    ) -> [SessionInfo] {
        let words = query.lowercased().split(separator: " ")
        return sessions.filter { session in
            guard session.ref != nil, session.ref != source else { return false }
            // every word, anywhere in what the row shows.
            let shown = "\(session.displayTitle) \(session.machine) \(session.place)".lowercased()
            return words.allSatisfy { shown.contains($0) }
        }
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
    /// The selected machine disappeared before the app could send a request.
    struct Disconnected: LocalizedError {
        var errorDescription: String? {
            "its machine is not connected"
        }
    }

    struct Unavailable: LocalizedError {
        let message: String
        var errorDescription: String? {
            message
        }
    }

    struct Attempt: Identifiable, Equatable {
        /// The input id, made once.
        let id: String
        let answer: AnswerRef
        let to: SessionRef
        /// The session and its machine, in words.
        let place: String
        let text: String
        let incarnation: String
        let pairing: Endpoint
        var state: State
        /// An attempt ended without the server's word; a refusal after
        /// that proves nothing.
        var uncertain = false
    }

    enum State: Equatable {
        case sending
        /// The server may hold it or not.
        case unconfirmed(ErrorText)
        /// Another client controls the session. Nothing was recorded, and
        /// control is taken only if the person says so.
        case needsControl
    }

    typealias Submit = @MainActor (SessionRef, Endpoint, Command) async throws -> Void

    /// How a delivery ended, for the sheet of that answer alone: another
    /// answer's sheet may be open when it does.
    enum Outcome: Equatable {
        case delivered
        /// Refused, with the reason in words.
        case refused(ErrorText)
    }

    private(set) var attempts: [Attempt] = []
    /// The outcome of the last delivery of each answer.
    private(set) var outcomes: [AnswerRef: Outcome] = [:]
    @ObservationIgnored private let submit: Submit

    init(submit: @escaping Submit) {
        self.submit = submit
    }

    /// The delivery under way for `answer`, if any.
    func attempt(for answer: AnswerRef) -> Attempt? {
        attempts.first { $0.answer == answer }
    }

    /// Starts a delivery, unless the answer already has one under way.
    @discardableResult
    func send(
        _ text: String, answer: AnswerRef, to: SessionRef, place: String,
        supportsSessionInputs: Bool? = nil, incarnation: String? = nil, pairing: Endpoint? = nil
    ) -> Task<Void, Never>? {
        guard attempt(for: answer) == nil else { return nil }
        guard supportsSessionInputs == true, let incarnation, let pairing, pairing.baseURL == to.server,
              !incarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        else {
            let message = supportsSessionInputs == false ? SessionModel.upgradeMessage
                : "The destination's session identity is unavailable."
            outcomes[answer] = .refused(ErrorText(summary: message))
            return nil
        }
        outcomes[answer] = nil
        let attempt = Attempt(
            id: EvID.make(),
            answer: answer,
            to: to,
            place: place,
            text: text,
            incarnation: incarnation,
            pairing: pairing,
            state: .sending
        )
        attempts.append(attempt)
        return Task { await deliver(attempt.id, claiming: false) }
    }

    /// Sends the same attempt again; only a confirmed control refusal can
    /// authorize taking control with the input.
    @discardableResult
    func retry(_ id: String, claiming: Bool = false) -> Task<Void, Never>? {
        guard let i = attempts.firstIndex(where: { $0.id == id }), attempts[i].state != .sending else { return nil }
        let takeControl = claiming && attempts[i].state == .needsControl && !attempts[i].uncertain
        attempts[i].state = .sending
        return Task { await deliver(id, claiming: takeControl) }
    }

    /// The sheet of `answer` has shown how its delivery ended.
    func seen(_ answer: AnswerRef) {
        outcomes[answer] = nil
    }

    /// Forgets an attempt: one that recorded nothing, or one the person
    /// gives up on knowing it may have arrived.
    func drop(_ id: String) {
        attempts.removeAll { $0.id == id && $0.state != .sending }
    }

    private func deliver(_ id: String, claiming: Bool) async {
        guard let attempt = attempts.first(where: { $0.id == id }) else { return }
        do {
            // queued: it waits its turn when the session is at work.
            let command = Command.submitGuarded(
                id: attempt.id, text: attempt.text, mode: .queue, expectedIncarnation: attempt.incarnation,
                takeControl: claiming
            )
            try await submit(attempt.to, attempt.pairing, command)
            attempts.removeAll { $0.id == id }
            outcomes[attempt.answer] = .delivered
        } catch {
            guard let i = attempts.firstIndex(where: { $0.id == id }) else { return }
            let unsent = error is Disconnected || error is Unavailable || (error as? EvError)?.isRefusal == true
            let refused = unsent && !attempts[i].uncertain
            if refused, let error = error as? EvError, error.status == 409, error.code == "not_controller" {
                attempts[i].state = .needsControl
            } else if refused {
                attempts.remove(at: i)
                let why = ErrorText(error) ?? "The send was cancelled."
                outcomes[attempt.answer] = .refused(why.of("Not sent to \(attempt.place)"))
            } else {
                attempts[i].uncertain = true
                attempts[i].state = .unconfirmed(ErrorText(error) ?? "The send was cancelled.")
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
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var note = ""
    @State private var sent = false
    @State private var query = ""

    var body: some View {
        let forwards = sessions.forwards
        let attempt = forwards.attempt(for: forwarded.answer)
        // of this answer only: another answer's delivery may end meanwhile.
        let outcome = forwards.outcomes[forwarded.answer]
        NavigationStack {
            List {
                if let attempt {
                    Delivery(attempt: attempt, forwards: forwards)
                } else {
                    Section {
                        // with many sessions the one wanted is screens
                        // away: a few letters of its name find it. a row
                        // of its own, which stays while the rows under it
                        // change; in the header it lost the keyboard at
                        // the first letter.
                        if sessions.sessions.count > 6 {
                            HStack(spacing: 8) {
                                Image(systemName: "magnifyingglass")
                                    .foregroundStyle(Theme.inkDim)
                                    .accessibilityHidden(true)
                                TextField("Find a session", text: $query)
                                    .textInputAutocapitalization(.never)
                                    .autocorrectionDisabled()
                                    .accessibilityIdentifier("forward-find")
                            }
                            .listRowBackground(Theme.raised)
                        }
                        ForEach(targets, id: \.ref) { session in
                            Button { send(to: session) } label: {
                                SessionRow(session: session, showsMachine: sessions.machines.count > 1)
                                    .padding(.vertical, Space.tight)
                                    .contentShape(.rect)
                            }
                            .buttonStyle(.plain)
                            .accessibilityIdentifier(session.displayTitle)
                            .listRowBackground(Theme.raised)
                        }
                    } header: {
                        Text("Send to")
                    } footer: {
                        if case let .refused(why) = outcome {
                            Text(why.summary).foregroundStyle(Theme.failed).errorDetail(why)
                        } else if targets.isEmpty {
                            Text(query.isEmpty ? "No other session to send to." : "No session matches.")
                        }
                    }
                }
            }
            // the keyboard follows a drag down and goes, as in Messages.
            .scrollDismissesKeyboard(.interactively)
            .scrollContentBackground(.hidden)
            // the note stays above the list, not in it: as a row, the list
            // gave it the height of the whole note, and a long note pushed
            // the sessions off the sheet.
            .safeAreaInset(edge: .top, spacing: 0) {
                if attempt == nil {
                    VStack(alignment: .leading, spacing: 10) {
                        TextField("Add a note", text: $note, axis: .vertical)
                            .lineLimit(1 ... 4)
                            .accessibilityIdentifier("forward-note")
                        Divider()
                        Text(forwarded.preview)
                            .font(.footnote)
                            .foregroundStyle(Theme.inkDim)
                            .lineLimit(2)
                    }
                    .padding(14)
                    .background(Theme.raised, in: .rect(cornerRadius: Radius.panel))
                    .padding(.horizontal, 16)
                    .padding(.top, 8)
                }
            }
            .background(Theme.background)
            .navigationTitle("Send to Session")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    // closing stops nothing: a delivery goes on without it.
                    Button(role: .close) { dismiss() }
                }
            }
            .animation(Motion.arrive(reduceMotion), value: attempt?.state)
            .sensoryFeedback(.success, trigger: sent)
            .onChange(of: outcome) {
                if outcome == .delivered {
                    forwards.seen(forwarded.answer)
                    sent = true
                    dismiss()
                }
            }
            .onAppear {
                // delivered while the sheet was closed: nothing left to show.
                if outcome == .delivered {
                    forwards.seen(forwarded.answer)
                }
            }
        }
        .presentationDetents([.medium, .large])
    }

    private var targets: [SessionInfo] {
        // the assistants first, as the list has them.
        Forwarded.targets(
            among: sessions.assistants(in: .all).compactMap(\.session) + sessions.sessions,
            from: forwarded.answer.session, matching: query
        )
    }

    private func send(to session: SessionInfo) {
        guard let ref = session.ref else { return }
        let machine = sessions.machines.count > 1 && !session.machine.isEmpty ? " on \(session.machine)" : ""
        sessions.forwards.send(
            Forwarded.message(note: note, text: forwarded.text),
            answer: forwarded.answer, to: ref, place: "“\(session.displayTitle)”\(machine)",
            supportsSessionInputs: sessions.machines.first { $0.id == ref.server }?.info?
                .supportsSessionInputs, incarnation: session.incarnation,
            pairing: sessions.client(for: ref.server)?.endpoint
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
                        "\(why.summary) It may have reached \(attempt.place). "
                            + "Trying again sends the same message, which arrives once."
                    )
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                    .errorDetail(why)
                }
                Button("Try Again") { forwards.retry(attempt.id) }
                Button("Give Up", role: .destructive) { forwards.drop(attempt.id) }
            case .needsControl:
                VStack(alignment: .leading, spacing: 4) {
                    Text("Another client controls the session").font(.headline)
                    Text("Nothing was sent to \(attempt.place). Sending takes control from the other client.")
                        .font(.footnote)
                        .foregroundStyle(Theme.inkDim)
                }
                Button("Take Control and Send") { forwards.retry(attempt.id, claiming: true) }
                Button("Don't Send", role: .cancel) { forwards.drop(attempt.id) }
            }
        }
        .listRowBackground(Theme.raised)
    }
}
