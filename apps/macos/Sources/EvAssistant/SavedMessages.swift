import AssistantKit
import SwiftUI

struct SavedMessages: View {
    let book: Notebook
    @Environment(\.dismiss) private var dismiss
    @State private var result: String?
    @State private var checking = false
    @State private var discard: QuestionSend?
    @State private var retry: QuestionSend?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Drafts").font(.title2.bold())
            Text(
                "Unconfirmed sends may have arrived. This Mac keeps a copy. Unsent drafts disappear on quit.",
            )
            .foregroundStyle(.secondary)
            if let problem = book.outboxNotice {
                Text(problem).textSelection(.enabled).foregroundStyle(.red)
            }
            if let result {
                Text(result).textSelection(.enabled)
            }
            if book.savedDrafts.isEmpty, book.savedQuestions.isEmpty {
                ContentUnavailableView("No other drafts", systemImage: "tray")
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 14) {
                        ForEach(book.savedQuestions) { send in
                            question(send)
                            Divider()
                        }
                        ForEach(book.savedDrafts) { draft in
                            entry(draft)
                            Divider()
                        }
                    }
                }
            }
            HStack {
                Spacer()
                Button("Done") { dismiss() }.keyboardShortcut(.cancelAction)
            }
        }
        .frame(width: 430, height: 350)
        .padding(20)
        .disabled(checking)
        .interactiveDismissDisabled(checking)
        .confirmationDialog("Discard the saved action?", isPresented: shown($discard), presenting: discard) { send in
            Button("Discard", role: .destructive) {
                perform { try await book.discard(send) }
            }
        } message: { _ in
            Text("This removes the local copy. It cannot undo an action on the server.")
        }
        .confirmationDialog("Retry this action?", isPresented: shown($retry), presenting: retry) { send in
            Button("Retry") { retrySend(send) }
        } message: { send in
            Text("The server will reuse the original operation ID. This can start work or close a question.\n\n" +
                send.summary)
        }
    }

    private func shown(_ item: Binding<QuestionSend?>) -> Binding<Bool> {
        Binding(get: { item.wrappedValue != nil }, set: { visible in
            if !visible {
                item.wrappedValue = nil
            }
        })
    }

    private func question(_ send: QuestionSend) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            HStack {
                Text(name(send.target)).fontWeight(.medium).lineLimit(1)
                Text(send.target.session.prefix(8)).font(.caption.monospaced()).foregroundStyle(.secondary)
                Spacer()
                Text("Unconfirmed question action").font(.callout)
            }
            Text(send.summary).textSelection(.enabled)
            HStack {
                Button("Check Status") { perform { result = try await book.check(send) } }
                Button("Retry…") { retry = send }
                Button("Discard…") { discard = send }
            }
        }
    }

    private func retrySend(_ send: QuestionSend) {
        perform {
            switch try await book.retry(send) {
            case .accepted: result = "The server received the action."
            case .uncertain: result = "The action is still unconfirmed."
            case let .refused(detail): result = detail
            case .needsControl: result = "Another client has control. Ask it to release the chapter before retrying."
            }
        }
    }

    private func entry(_ draft: Draft) -> some View {
        let pending = draft.pending != nil && !draft.needsControl
        return VStack(alignment: .leading, spacing: 7) {
            HStack {
                Text(name(draft.target)).fontWeight(.medium).lineLimit(1)
                Text(draft.target.session.prefix(8)).font(.caption.monospaced()).foregroundStyle(.secondary)
                Spacer()
                Text(pending ? "Unconfirmed" : "Unsent").font(.callout)
            }
            if !draft.message.isEmpty {
                Text(draft.message).lineLimit(4).textSelection(.enabled)
            }
            ForEach(draft.attachments.enumerated(), id: \.offset) { _, file in
                Label(file.name, systemImage: "photo").lineLimit(1)
            }
            if let notice = draft.notice {
                Text(notice).font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
            }
            ViewThatFits(in: .horizontal) {
                HStack { buttons(draft, pending: pending) }.fixedSize()
                VStack(alignment: .leading) { buttons(draft, pending: pending) }
            }
            .disabled(draft.busy || book.opening)
        }
    }

    @ViewBuilder private func buttons(_ draft: Draft, pending: Bool) -> some View {
        Button("View Chapter") {
            perform {
                try await book.reveal(draft)
                dismiss()
            }
        }
        if pending {
            Button("Check Status") {
                perform {
                    await draft.check(via: book.daemon)
                    if draft.pending == nil {
                        result = draft.notice ?? "The server received the message."
                    }
                }
            }
        }
        if !draft.message.isEmpty {
            Button("Copy Text") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(draft.message, forType: .string)
            }
        }
        DiscardButton(draft: draft)
    }

    private func perform(_ action: @escaping @MainActor () async throws -> Void) {
        guard !checking else { return }
        checking = true
        result = nil
        Task {
            defer { checking = false }
            do { try await action() } catch { result = error.localizedDescription }
        }
    }

    private func name(_ target: Target) -> String {
        switch target.conversation {
        case .primary: "ev"
        case let .named(id): book.catalog?[target.conversation]?.name ?? "Assistant \(id.prefix(8))"
        case let .session(id, _): book.catalog?[target.conversation]?.name ?? "Session \(id.prefix(8))"
        }
    }
}

private struct DiscardButton: View {
    let draft: Draft
    @State private var confirming = false

    var body: some View {
        Button("Discard…") { confirming = true }
            .confirmationDialog("Discard the local copy?", isPresented: $confirming) {
                Button("Discard", role: .destructive) { Task { await draft.edit(discard: true) } }
            } message: {
                Text("This removes the draft from this Mac. It cannot recall a message on the server.")
            }
    }
}
