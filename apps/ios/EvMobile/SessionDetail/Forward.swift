import EvKit
import SwiftUI

/// What one session said, on its way to another.
struct Forwarded: Identifiable {
    let id = UUID()
    let text: String
    /// The session that said it: it is not offered as a place to send to.
    let from: String

    /// The message the other session gets: the person's note, then the
    /// words as they were said.
    static func message(note: String, text: String) -> String {
        let note = note.trimmingCharacters(in: .whitespacesAndNewlines)
        return note.isEmpty ? text : note + "\n\n" + text
    }
}

/// Hands an answer to another session: a review to the session that wrote
/// the change, a plan to the one that will carry it out.
struct ForwardSheet: View {
    let forwarded: Forwarded
    @Environment(SessionsModel.self) private var sessions
    @Environment(\.dismiss) private var dismiss
    @State private var note = ""
    @State private var sending: SessionRef?
    @State private var sent = false
    @State private var problem: String?
    /// One input id for each session tried: a second tap after a lost
    /// answer repeats the same message, and the server takes it once.
    @State private var ids: [SessionRef: String] = [:]

    var body: some View {
        NavigationStack {
            List {
                Section {
                    TextField("Add a note", text: $note, axis: .vertical)
                        .lineLimit(1 ... 4)
                        .accessibilityIdentifier("forward-note")
                    // as words: a preview has no room for the marks of Markdown.
                    Text(String(inlineMarkdown(forwarded.text).characters))
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .lineLimit(3)
                }
                .listRowBackground(Theme.raised)
                Section {
                    ForEach(targets, id: \.ref) { session in
                        Button { send(to: session) } label: {
                            HStack {
                                SessionRow(session: session, showsMachine: sessions.machines.count > 1)
                                if sending == session.ref {
                                    ProgressView()
                                }
                            }
                            .contentShape(.rect)
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier(session.displayTitle)
                        .listRowBackground(Theme.raised)
                    }
                } header: {
                    Text("Send to")
                } footer: {
                    if let problem {
                        Text(problem).foregroundStyle(Theme.failed)
                    } else if targets.isEmpty {
                        Text("No other session to send to.")
                    }
                }
                .disabled(sending != nil)
            }
            .scrollContentBackground(.hidden)
            .background(Theme.background)
            .navigationTitle("Send to Session")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
            .sensoryFeedback(.success, trigger: sent)
        }
        .presentationDetents([.medium, .large])
    }

    private var targets: [SessionInfo] {
        sessions.sessions.filter { $0.id != forwarded.from && $0.ref != nil }
    }

    private func send(to session: SessionInfo) {
        guard let ref = session.ref, let client = sessions.client(for: ref.server) else { return }
        let id = ids[ref] ?? EvID.make()
        ids[ref] = id
        sending = ref
        problem = nil
        let text = Forwarded.message(note: note, text: forwarded.text)
        Task {
            do {
                // queued: it waits its turn when the session is at work.
                try await client.commandClaiming(ref.id, .submit(id: id, text: text, mode: .queue))
                sent = true
                dismiss()
            } catch {
                problem = "Not sent to \(session.displayTitle): \(error.localizedDescription)"
            }
            sending = nil
        }
    }
}
