import AssistantKit
import SwiftUI

struct SavedMessages: View {
    let book: Notebook
    @Environment(\.dismiss) private var dismiss
    @State private var result: String?
    @State private var checking = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Drafts").font(.title2.bold())
            Text(
                "Unconfirmed messages may already have arrived. The app saves them on this Mac. Unsent drafts disappear when you quit.",
            )
            .foregroundStyle(.secondary)
            if let problem = book.outboxNotice {
                Text(problem).textSelection(.enabled).foregroundStyle(.red)
            }
            if let result {
                Text(result).textSelection(.enabled)
            }
            if book.savedDrafts.isEmpty {
                ContentUnavailableView("No other drafts", systemImage: "tray")
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 14) {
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
            if !draft.text.isEmpty {
                Text(draft.text).lineLimit(4).textSelection(.enabled)
            }
            ForEach(draft.attachments.indices, id: \.self) { index in
                Label(draft.attachments[index].name, systemImage: "photo").lineLimit(1)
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
        if !draft.text.isEmpty {
            Button("Copy Text") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(draft.text, forType: .string)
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
        guard case let .named(id) = target.assistant else { return "ev" }
        return book.catalog?.named.first { $0.config.id == id }?.config.name ?? "Assistant \(id.prefix(8))"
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
