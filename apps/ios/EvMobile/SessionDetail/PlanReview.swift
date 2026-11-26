import EvKit
import SwiftUI

/// The plan the model presented, above the composer: ready to be read.
/// One line, as the goal's is; the plan itself opens in a sheet.
struct PlanBar: View {
    let review: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button(action: review) {
            HStack(spacing: Space.close) {
                Image(systemName: "list.bullet.clipboard")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(Theme.planMode)
                    // once, as it becomes ready.
                    .symbolEffect(.bounce, value: reduceMotion ? 0 : 1)
                    .frame(width: 20)
                Text("Plan ready")
                    .font(.subheadline.weight(.medium))
                Spacer(minLength: Space.close)
                Text("Review").font(.subheadline.weight(.semibold)).foregroundStyle(Theme.planMode)
            }
            .padding(.horizontal, Space.card)
            .padding(.vertical, Space.block)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
        .accessibilityHint("Opens the plan")
    }
}

/// The plan, to read and to accept. It shows the draft as the server has
/// it now. Accepting sends back the very revision and text that were
/// read, so what is implemented is what was reviewed; a draft that changed
/// since the model presented it cannot be accepted, and says so. The
/// session keeps the handoff: one whose answer was lost shows here, in
/// this sheet or one opened later, to be sent again as the same input.
struct PlanSheet: View {
    let model: SessionModel
    /// The revision the model presented.
    let presented: String
    @Environment(\.dismiss) private var dismiss
    @State private var draft: Draft = .loading
    @State private var passage: Passage?
    @State private var sentComment = false
    /// This sheet asked: a refusal an earlier one got is not shown again.
    @State private var asked = false

    enum Draft {
        case loading
        case loaded(FileContent)
        case failed(ErrorText)
    }

    private struct Passage: Identifiable {
        let id = UUID()
        let text: String
    }

    var body: some View {
        NavigationStack {
            Group {
                switch draft {
                case .loading:
                    ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
                case let .failed(reason):
                    ContentUnavailableView(
                        "Can't Read the Plan", systemImage: "exclamationmark.triangle",
                        description: Text(reason.summary)
                    )
                    .errorDetail(reason)
                case let .loaded(file):
                    ScrollView {
                        MarkdownText(source: file.content, comment: { passage = Passage(text: $0) })
                            .textSelection(.enabled)
                            .readingSheetColumn()
                            .padding(.vertical, Space.block)
                    }
                }
            }
            .background(Theme.background)
            .navigationTitle("Plan")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(role: .close) { dismiss() }
                }
                if case let .loaded(file) = draft {
                    ToolbarItem(placement: .primaryAction) {
                        CopyToolbarButton { file.content }
                    }
                }
            }
            .safeAreaBar(edge: .bottom) { footer }
        }
        .tint(Theme.planMode)
        .presentationDetents([.large])
        .task { await load() }
        .interactiveDismissDisabled(model.handoff?.phase == .sending)
        .sheet(item: $passage, onDismiss: closeAfterComment, content: commentSheet)
        // taken, by the server's answer or by the journal's record,
        // whichever comes first: the sheet closes once.
        .onChange(of: model.handoff?.phase) { _, phase in
            if phase == .settled {
                dismiss()
            }
        }
    }

    private func closeAfterComment() {
        if sentComment {
            dismiss()
        }
    }

    private func commentSheet(_ selected: Passage) -> some View {
        PlanComment(passage: selected.text) { note in
            guard model.caughtUp, model.state.planning, !model.state.isRunning,
                  model.state.proposal == presented, case let .loaded(file) = draft, file.version == presented,
                  model.handoff?.phase != .sending, model.handoff?.phase != .unconfirmed
            else { return false }
            let quote = selected.text.components(separatedBy: .newlines).map { "> " + $0 }.joined(separator: "\n")
            let message = "Revise the plan using this feedback.\n\n\(quote)\n\n\(note)"
            guard model.send(message, mode: .queue) != nil else { return false }
            sentComment = true
            passage = nil
            return true
        }
    }

    @ViewBuilder
    private var footer: some View {
        if case let .loaded(file) = draft {
            let phase = model.handoff?.phase
            let current = file.version == presented
            let unconfirmed = phase == .unconfirmed
            VStack(spacing: Space.close) {
                PlanNotice(phase: phase, refusal: model.handoff?.refusal, asked: asked, current: current)
                Button {
                    accept(file)
                } label: {
                    Group {
                        if phase == .sending {
                            ProgressView()
                        } else {
                            Text(unconfirmed ? "Try Again" : "Implement")
                        }
                    }
                    .font(.body.weight(.semibold))
                    .frame(maxWidth: .infinity, minHeight: 28)
                }
                .buttonStyle(.glassProminent)
                // an unconfirmed handoff goes again as it was read, even
                // when the draft has changed since.
                .disabled(phase == .sending || !(current || unconfirmed))
                Text("It works turn after turn until the plan is done.")
                    .font(.meta)
                    .foregroundStyle(Theme.inkDim)
            }
            .readingSheetColumn()
            .padding(.top, Space.close)
            .padding(.bottom, Space.close)
        }
    }

    private func load() async {
        do {
            draft = try await .loaded(model.client.file(model.id, path: PlanState.draft(of: model.id)))
        } catch {
            // closed while it read: there is no one to tell.
            if let text = ErrorText(error) {
                draft = .failed(text)
            }
        }
    }

    private func accept(_ file: FileContent) {
        asked = true
        Task {
            await model.accept(plan: file)
            // refused: the draft may be why. read it again, so a changed
            // one says so and asks for a fresh review.
            if case .refused = model.handoff?.phase {
                await load()
            }
        }
    }
}

private struct PlanComment: View {
    let passage: String
    let send: (String) -> Bool
    @Environment(\.dismiss) private var dismiss
    @FocusState private var focused: Bool
    @State private var note = ""
    @State private var refused = false

    private var trimmed: String {
        note.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Text(passage)
                        .foregroundStyle(Theme.inkDim)
                        .lineLimit(5)
                        .accessibilityIdentifier("plan-comment-quote")
                    TextField("What should change?", text: $note, axis: .vertical)
                        .lineLimit(3 ... 8)
                        .focused($focused)
                        .accessibilityIdentifier("plan-comment-note")
                    if refused {
                        Text("Review the latest plan before sending this comment.")
                            .font(.footnote)
                            .foregroundStyle(Theme.failed)
                    }
                }
                .listRowBackground(Theme.raised)
            }
            .paper()
            .navigationTitle("Comment")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Send") { refused = !send(trimmed) }
                        .disabled(trimmed.isEmpty)
                }
            }
        }
        .tint(Theme.planMode)
        .interactiveDismissDisabled(!trimmed.isEmpty)
        .onAppear { focused = true }
    }
}

/// What stands between the plan and its implementation, above the button:
/// a handoff that could not be confirmed, a refusal, or a changed draft.
private struct PlanNotice: View {
    let phase: PlanHandoff.Phase?
    /// The server refused a retry: said, though the first send may stand.
    let refusal: String?
    let asked: Bool
    let current: Bool

    var body: some View {
        if let text {
            Text(text)
                .font(.meta)
                .foregroundStyle(refused ? Theme.failed : Theme.inkDim)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var refused: Bool {
        if case .refused = phase {
            return asked
        }
        return false
    }

    private static let unconfirmed =
        "Couldn't confirm that the plan was taken. Trying again sends the same request, so it can't start twice."

    private var text: String? {
        switch phase {
        case .unconfirmed:
            // calm: nothing failed for certain, and trying again is safe.
            [refusal, Self.unconfirmed].compactMap(\.self).joined(separator: " ")
        case let .refused(reason) where asked:
            reason
        default:
            current ? nil : "The draft changed after it was presented. Ask for it to be presented again."
        }
    }
}
