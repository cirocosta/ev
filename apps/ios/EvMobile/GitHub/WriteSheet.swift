import EvKit
import SwiftUI

/// The drafts of GitHub writes, kept on disk with the id of the write in
/// flight, so a relaunch observes that write instead of sending another.
@MainActor @Observable
final class Drafts {
    static let shared = Drafts()
    private(set) var all: [GitHub.DraftTarget: GitHub.Draft] = [:]
    @ObservationIgnored private let shelf: GitHub.DraftShelf

    init(shelf: GitHub.DraftShelf = .standard) {
        self.shelf = shelf
        for draft in shelf.load() {
            all[draft.target] = draft
        }
    }

    func draft(_ target: GitHub.DraftTarget, base: GitHub.Expect?) -> GitHub.Draft {
        if let kept = all[target] {
            return kept
        }
        return GitHub.Draft(target: target, title: base?.title ?? "", body: base?.body ?? "", base: base)
    }

    func put(_ draft: GitHub.Draft) {
        all[draft.target] = draft
        try? shelf.save(Array(all.values))
    }

    func remove(_ target: GitHub.DraftTarget) {
        all[target] = nil
        try? shelf.save(Array(all.values))
    }
}

/// Writes one thing to GitHub: a comment, a reply, an edit, a state
/// change or a new issue. The draft and the id of what was sent survive
/// closing the sheet; closing it does not take a sent write back.
struct WriteSheet: View {
    let client: EvClient
    let repository: GitHub.Repository
    let target: GitHub.DraftTarget
    var base: GitHub.Expect?
    /// Called with the receipt once GitHub has it.
    let done: (GitHub.OperationStatus) -> Void
    @State private var draft: GitHub.Draft?
    @State private var busy = false
    @State private var confirmingResend = false
    @Environment(\.dismiss) private var dismiss
    private var drafts: Drafts {
        Drafts.shared
    }

    var body: some View {
        NavigationStack {
            Form {
                if let draft {
                    fields(draft)
                    status(draft)
                }
            }
            .scrollContentBackground(.hidden)
            .background { Theme.background.ignoresSafeArea() }
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(sendTitle) { Task { await send() } }
                        .disabled(!canSend)
                        .accessibilityIdentifier("composer-send")
                }
            }
            .confirmationDialog(
                "Send as a new write?", isPresented: $confirmingResend, titleVisibility: .visible
            ) {
                Button("Send Again", role: .destructive) {
                    draft?.abandon()
                    save()
                    Task { await send() }
                }
            } message: {
                Text("GitHub may already have the first one. Sending again can post it twice.")
            }
        }
        .task {
            draft = drafts.draft(target, base: base)
            // a write in flight when the app last stopped: observe it.
            if draft?.submission != nil {
                await resume()
            }
        }
    }

    @ViewBuilder
    private func fields(_: GitHub.Draft) -> some View {
        if isStateChange {
            Section {
                Text(target.purpose == "state-closed"
                    ? "Close #\(target.number ?? 0)?" : "Reopen #\(target.number ?? 0)?")
            }
            .listRowBackground(Theme.raised)
        } else {
            Section {
                if takesTitle {
                    TextField("Title", text: binding(\.title))
                        .accessibilityIdentifier("composer-title")
                }
                TextEditor(text: binding(\.body))
                    .frame(minHeight: 160)
                    .accessibilityIdentifier("composer-text")
            } footer: {
                Text("Sent with the server's GitHub account.")
            }
            .listRowBackground(Theme.raised)
        }
    }

    @ViewBuilder
    private func status(_ draft: GitHub.Draft) -> some View {
        switch draft.submission?.outcome {
        case .pending:
            Section {
                Label("Sending…", systemImage: "arrow.up.circle").foregroundStyle(Theme.inkDim)
            }
        case let .unknown(message):
            Section {
                VStack(alignment: .leading, spacing: 6) {
                    Label("Outcome unknown", systemImage: "questionmark.diamond")
                        .font(.body.weight(.semibold))
                        .foregroundStyle(Theme.waiting)
                        .accessibilityIdentifier("outcome-unknown")
                    Text(message).font(.footnote).foregroundStyle(Theme.inkDim)
                    Text("It is not sent again. Check whether GitHub has it, or open the item there.")
                        .font(.footnote)
                }
                Button("Check Again", systemImage: "arrow.clockwise") { Task { await resume() } }
                    .accessibilityIdentifier("check-again")
                Button("Send as New…", systemImage: "paperplane") { confirmingResend = true }
            }
        case let .rejected(message):
            Section {
                Label(message, systemImage: "exclamationmark.triangle").foregroundStyle(Theme.failed)
                    .accessibilityIdentifier("outcome-rejected")
            }
        case let .conflict(current):
            Section("Changed on GitHub") {
                if let title = current.title, takesTitle {
                    Text(title).font(.body.weight(.semibold))
                }
                Text(current.body ?? "").font(.footnote)
                Button("Edit From This Version") {
                    self.draft?.base = current
                    self.draft?.abandon()
                    save()
                }
                Text("GitHub checks no version on edits: a change made just before yours can still be replaced.")
                    .font(.caption)
                    .foregroundStyle(Theme.inkDim)
            }
        case nil:
            EmptyView()
        }
    }

    private var title: String {
        switch target.purpose {
        case "comment": "Comment"
        case "reply": "Reply"
        case "edit-comment": "Edit Comment"
        case "edit-item": "Edit"
        case "new-issue": "New Issue"
        case "state-closed": "Close"
        default: "Reopen"
        }
    }

    private var sendTitle: String {
        isStateChange ? title : target.purpose.hasPrefix("edit") ? "Save" : "Send"
    }

    private var isStateChange: Bool {
        target.purpose.hasPrefix("state-")
    }

    private var takesTitle: Bool {
        target.purpose == "edit-item" || target.purpose == "new-issue"
    }

    private var canSend: Bool {
        guard let draft, !busy else { return false }
        if draft.isUnknown {
            return false
        }
        if isStateChange {
            return true
        }
        let body = draft.body.trimmingCharacters(in: .whitespacesAndNewlines)
        return takesTitle ? !draft.title.trimmingCharacters(in: .whitespaces).isEmpty : !body.isEmpty
    }

    private func binding(_ path: WritableKeyPath<GitHub.Draft, String>) -> Binding<String> {
        Binding {
            draft?[keyPath: path] ?? ""
        } set: { value in
            if path == \.title {
                draft?.edit(title: value)
            } else {
                draft?.edit(body: value)
            }
            save()
        }
    }

    private func save() {
        if let draft {
            drafts.put(draft)
        }
    }

    /// The write a draft asks for, under `id`.
    private func operation(_ id: String, _ draft: GitHub.Draft) -> GitHub.Operation {
        let item = target.kind == .pull ? "pull" : "issue"
        var o: GitHub.Operation
        switch target.purpose {
        case "comment":
            o = GitHub.Operation(id: id, kind: "comment.create")
            o.number = target.number
            o.body = draft.body
        case "reply":
            o = GitHub.Operation(id: id, kind: "review_comment.reply")
            o.number = target.number
            o.commentId = target.commentId
            o.body = draft.body
        case "edit-comment":
            o = GitHub.Operation(id: id, kind: "comment.update")
            o.commentId = target.commentId
            o.body = draft.body
            o.expect = draft.base.map { GitHub.Expect(body: $0.body) }
        case "edit-item":
            o = GitHub.Operation(id: id, kind: "\(item).update")
            o.number = target.number
            o.title = draft.title
            o.body = draft.body
            o.expect = draft.base
        case "new-issue":
            o = GitHub.Operation(id: id, kind: "issue.create")
            o.title = draft.title
            o.body = draft.body
        default:
            o = GitHub.Operation(id: id, kind: "\(item).update")
            o.number = target.number
            o.state = target.purpose == "state-closed" ? "closed" : "open"
        }
        return o
    }

    private func send() async {
        guard var current = draft else { return }
        let snapshot = current
        let operation = current.send { operation($0, snapshot) }
        draft = current
        save()
        await deliver(operation)
    }

    /// Observes the write in flight: a pending one is sent again under its
    /// id, which the server answers without sending it twice; an unknown
    /// one is looked for.
    private func resume() async {
        guard let submission = draft?.submission else { return }
        busy = true
        defer { busy = false }
        if case .pending = submission.outcome {
            await deliver(submission.operation)
            return
        }
        do {
            try await settle(client.githubOperation(submission.operation.id))
        } catch {
            draft?.failed(error)
            save()
        }
    }

    private func deliver(_ operation: GitHub.Operation) async {
        busy = true
        defer { busy = false }
        do {
            try await settle(client.githubSubmit(repository, operation))
        } catch {
            draft?.failed(error)
            save()
        }
    }

    private func settle(_ status: GitHub.OperationStatus) {
        guard var current = draft else { return }
        let finished = current.settle(status)
        draft = current
        if finished {
            drafts.remove(target)
            done(status)
            dismiss()
        } else {
            save()
            if status.phase == "applied" {
                done(status)
            }
        }
    }
}
