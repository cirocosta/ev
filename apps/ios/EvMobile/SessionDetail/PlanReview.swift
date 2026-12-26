import EvKit
import SwiftUI
import UIKit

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
    var loadDraft: (() async throws -> FileContent)?
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var draft: Draft = .loading
    @State private var passage: Passage?
    @FocusState private var commentFocused: Bool
    @State private var keyboardPresented = false
    @State private var closing = false
    /// This sheet asked: a refusal an earlier one got is not shown again.
    @State private var asked = false

    enum Draft {
        case loading
        case loaded(FileContent, [FeedLine.MarkdownRow])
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
                case let .loaded(_, rows):
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            Label("Tap to comment", systemImage: "text.bubble")
                                .font(.footnote)
                                .foregroundStyle(Theme.inkDim)
                                .padding(.bottom, Space.block)
                            ForEach(rows.indices, id: \.self) { index in
                                let row = rows[index]
                                MarkdownText.row(row.block, selectable: true, comment: selectPassage)
                                    .padding(.top, index == rows.startIndex ? 0 : row.gap ?? Space.block)
                            }
                        }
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
                    Button(role: .close, action: close)
                }
                if case let .loaded(file, _) = draft {
                    ToolbarItem(placement: .primaryAction) {
                        CopyToolbarButton { file.content }
                    }
                }
            }
            .safeAreaBar(edge: .bottom) {
                if let passage {
                    PlanComment(passage: passage.text, focused: $commentFocused, cancel: clearPassage) {
                        sendComment($0, on: passage)
                    }
                    .id(passage.id)
                    .readingSheetColumn()
                    .padding(.vertical, Space.close)
                    .transition(.opacity)
                    .allowsHitTesting(!closing)
                } else {
                    footer
                        .transition(.opacity)
                }
            }
        }
        .tint(Theme.planMode)
        .presentationDetents([.large])
        .task { await load() }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)) { _ in
            if commentFocused {
                keyboardPresented = true
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardDidHideNotification)) { _ in
            keyboardPresented = false
            if closing {
                dismiss()
            }
        }
        .interactiveDismissDisabled(passage != nil || keyboardPresented || model.handoff?.phase == .sending)
        // taken, by the server's answer or by the journal's record,
        // whichever comes first: the sheet closes once.
        .onChange(of: model.handoff?.phase) { _, phase in
            if phase == .settled {
                close()
            }
        }
    }

    private func selectPassage(_ text: String) {
        guard passage == nil else { return }
        withAnimation(Motion.toggle(reduceMotion)) {
            passage = Passage(text: text)
        }
    }

    private func clearPassage() {
        commentFocused = false
        withAnimation(Motion.toggle(reduceMotion)) {
            passage = nil
        }
    }

    private func sendComment(_ note: String, on selected: Passage) -> Bool {
        guard model.caughtUp, model.state.planning, !model.state.isRunning,
              model.state.proposal == presented, case let .loaded(file, _) = draft, file.version == presented,
              model.handoff?.phase != .sending, model.handoff?.phase != .unconfirmed
        else { return false }
        let quote = selected.text.components(separatedBy: .newlines).map { "> " + $0 }.joined(separator: "\n")
        let message = "Revise the plan using this feedback.\n\n\(quote)\n\n\(note)"
        guard model.send(message, mode: .queue, planRevision: presented) != nil else { return false }
        close()
        return true
    }

    private func close() {
        guard !closing else { return }
        // let the sheet finish laying out for the keyboard before dismissing it.
        if keyboardPresented {
            closing = true
            commentFocused = false
        } else {
            dismiss()
        }
    }

    @ViewBuilder
    private var footer: some View {
        if case let .loaded(file, _) = draft {
            let phase = model.handoff?.phase
            let current = file.version == presented
            let unconfirmed = phase == .unconfirmed
            VStack(spacing: Space.close) {
                if model.supportsSessionInputs == false {
                    Text(SessionModel.upgradeMessage).font(.meta).foregroundStyle(Theme.failed)
                }
                PlanNotice(
                    phase: phase,
                    disposition: model.handoff?.disposition,
                    refusal: model.handoff?.refusal,
                    asked: asked,
                    current: current
                )
                Button {
                    accept(file)
                } label: {
                    Group {
                        if phase == .sending {
                            ProgressView().tint(Theme.onAccent)
                        } else {
                            Text(unconfirmed ? "Try Again" : "Implement")
                                .foregroundStyle(Theme.onAccent)
                        }
                    }
                    .font(.body.weight(.semibold))
                    .frame(maxWidth: .infinity, minHeight: 28)
                }
                .buttonStyle(.glassProminent)
                // an unconfirmed handoff goes again as it was read, even
                // when the draft has changed since.
                .disabled(model.supportsSessionInputs == false || phase == .sending || !(current || unconfirmed))
                Text("The request may wait in the queue before work starts.")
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
            let file = if let loadDraft {
                try await loadDraft()
            } else {
                try await model.client.file(model.id, path: PlanState.draft(of: model.id))
            }
            let rows = await Self.prepare(file.content)
            try Task.checkCancellation()
            draft = .loaded(file, rows)
        } catch {
            // closed while it read: there is no one to tell.
            if let text = ErrorText(error) {
                draft = .failed(text)
            }
        }
    }

    @concurrent private nonisolated static func prepare(_ content: String) async -> [FeedLine.MarkdownRow] {
        await MarkdownText.prepare([content])
        guard !Task.isCancelled else { return [] }
        return MarkdownBlock.cached(content).flatMap(FeedLine.markdownRows(of:))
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
    let focused: FocusState<Bool>.Binding
    let cancel: () -> Void
    let send: (String) -> Bool
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.verticalSizeClass) private var height
    @State private var note = ""
    @State private var refused = false

    private var trimmed: String {
        note.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: Space.close) {
                Label {
                    Text(passage)
                        .lineLimit(typeSize.isAccessibilitySize || height == .compact ? 1 : 2)
                        .accessibilityIdentifier("plan-comment-quote")
                } icon: {
                    Image(systemName: "text.bubble").foregroundStyle(Theme.planMode)
                }
                .font(.footnote)
                .foregroundStyle(Theme.inkDim)
                .frame(maxWidth: .infinity, alignment: .leading)
                Button("Cancel Comment", systemImage: "xmark") {
                    cancel()
                }
                .labelStyle(.iconOnly)
                .font(.footnote.weight(.semibold))
                .foregroundStyle(Theme.inkDim)
                .frame(width: 44, height: 44)
            }
            Divider()
            HStack(alignment: .bottom, spacing: Space.close) {
                TextField("Feedback", text: $note, axis: .vertical)
                    .lineLimit(1 ... (typeSize.isAccessibilitySize || height == .compact ? 2 : 4))
                    .focused(focused)
                    .accessibilityIdentifier("plan-comment-note")
                    .padding(.vertical, Space.close)
                ComposerAction(
                    title: "Send Feedback", symbol: "arrow.up",
                    look: trimmed.isEmpty ? .idle : .ready, accent: Theme.planMode
                ) {
                    refused = !send(trimmed)
                }
            }
            if refused {
                Text("Review the current plan before sending this comment.")
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                    .padding(.bottom, Space.close)
            }
        }
        .padding(.horizontal, Space.block)
        .padding(.bottom, Space.tight)
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
        .tint(Theme.planMode)
        .task { focused.wrappedValue = true }
    }
}

/// What stands between the plan and its implementation, above the button:
/// a handoff that could not be confirmed, a refusal, or a changed draft.
private struct PlanNotice: View {
    let phase: PlanHandoff.Phase?
    let disposition: SessionInput.Status?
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
        if phase == .discarded {
            return true
        }
        if case .refused = phase {
            return asked
        }
        return false
    }

    private static let unconfirmed =
        "Couldn't confirm that the plan was taken. Trying again sends the same request, so it can't start twice."

    private var text: String? {
        switch phase {
        case .discarded:
            "The implementation request was discarded before delivery. Review and implement the plan again."
        case .settled where disposition == .queued:
            "The implementation request was accepted and is waiting for delivery."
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
