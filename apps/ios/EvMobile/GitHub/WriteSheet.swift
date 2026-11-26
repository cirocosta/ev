import EvKit
import SwiftUI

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
    /// Every sheet shares the app's drafts; a fixture brings its own.
    var drafts = Drafts.shared
    @State private var busy = false
    @State private var confirmingResend = false
    /// Why the last Send sent nothing, or the last check found nothing.
    @State private var notSent: ErrorText?
    @FocusState private var typing: Bool
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase

    /// The draft as kept. Every sheet of a target shows and changes the
    /// same one, so a sheet never acts on a copy another has outdated.
    private var draft: GitHub.Draft? {
        drafts.all[target]
    }

    private func change(typing: Bool = false, _ edit: (inout GitHub.Draft) -> Void) {
        var kept = drafts.draft(target, base: base)
        edit(&kept)
        if typing {
            drafts.type(kept)
        } else {
            drafts.put(kept)
        }
    }

    var body: some View {
        NavigationStack {
            Form {
                if let anchor = target.anchor {
                    // what the comment is about, as the diff showed it.
                    Section {
                        Label {
                            VStack(alignment: .leading, spacing: Space.hair) {
                                Text(anchor.path)
                                    .font(.footnote.monospaced())
                                    .lineLimit(1)
                                    .truncationMode(.head)
                                Text("Line \(anchor.line), \(anchor.side == "LEFT" ? "as it was" : "as it is now")")
                                    .font(.caption)
                                    .foregroundStyle(Theme.inkDim)
                            }
                        } icon: {
                            Image(systemName: "text.bubble")
                        }
                    }
                }
                if let draft {
                    fields(draft)
                    if drafts.unsaved.contains(target), draft.revision > 0 || draft.submission != nil {
                        UnsavedDraft(drafts: drafts)
                    }
                    status(draft)
                } else if drafts.cleanupPending(target) {
                    PostedNotCleared(drafts: drafts) { dismiss() }
                }
                if let notSent {
                    Section {
                        Label(notSent.summary, systemImage: "exclamationmark.triangle").foregroundStyle(Theme.failed)
                            .accessibilityIdentifier("outcome-not-sent")
                            .errorDetail(notSent)
                    }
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
                    change { $0.abandon() }
                    Task { await send() }
                }
            } message: {
                Text("GitHub may already have the first one. Sending again can post it twice.")
            }
        }
        .task {
            if draft == nil, !drafts.cleanupPending(target) {
                drafts.put(drafts.draft(target, base: base))
            }
            // a write in flight when the app last stopped: observe it.
            if draft?.submission != nil {
                await resume()
            }
        }
        .onDisappear {
            // nothing typed and nothing sent: nothing to keep.
            if let draft, draft.submission == nil, draft.revision == 0 {
                drafts.remove(target)
            } else {
                drafts.flush()
            }
        }
        .onChange(of: scenePhase) {
            // the app may be ended in the background: typing is written first.
            if scenePhase != .active {
                // waited for: the app may not run again to finish it.
                drafts.flushNow()
            }
        }
    }

    @ViewBuilder
    private func fields(_: GitHub.Draft) -> some View {
        if isStateChange {
            Section {
                Text(target.purpose == "state-closed"
                    ? "Close #\(String(target.number ?? 0))?" : "Reopen #\(String(target.number ?? 0))?")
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
                    .focused($typing)
            } footer: {
                VStack(alignment: .leading, spacing: Space.tight) {
                    Text("Sent with the server's GitHub account.")
                    // its place is kept while hidden, so nothing moves when
                    // it shows; it stays while typing keeps the draft in
                    // memory, and goes once the writer has it on disk. Not
                    // announced: it would speak on every pause.
                    let saving = drafts.saving.contains(target) && !drafts.unsaved.contains(target)
                    Text("Saving draft…")
                        .foregroundStyle(Theme.inkDim)
                        .opacity(saving ? 1 : 0)
                        .accessibilityHidden(!saving)
                        .accessibilityIdentifier("draft-saving")
                }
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
                    .disabled(busy)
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
                    change {
                        $0.base = current
                        $0.abandon()
                    }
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
        case "line-comment": target.anchor.map { "Comment on Line \($0.line)" } ?? "Comment"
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
            change(typing: true) { kept in
                if path == \.title {
                    kept.edit(title: value)
                } else {
                    kept.edit(body: value)
                }
            }
        }
    }

    private func send() async {
        // the outcome shows below the text; the keyboard would cover it.
        typing = false
        // the draft as kept, which this sheet's edits were saved to.
        let snapshot = drafts.draft(target, base: base)
        notSent = nil
        do {
            try await drafts.submit(target, base: base, make: { operation($0, snapshot) }, deliver: deliver)
        } catch {
            notSent = (ErrorText(error) ?? "The save was cancelled.").of("Not sent: the draft could not be saved")
        }
    }

    /// Observes the write in flight: a pending one is sent again under its
    /// id, which the server answers without sending it twice; an unknown
    /// one is looked for.
    private func resume() async {
        guard let submission = drafts.all[target]?.submission else { return }
        notSent = nil
        busy = true
        defer { busy = false }
        if case .pending = submission.outcome {
            // Persist the retry before its receipt (or a late first receipt) can arrive.
            await send()
            return
        }
        do {
            try await settle(client.githubOperation(submission.operation.id))
        } catch {
            fail(submission.operation.id, error)
            if let why = ErrorText(error) {
                notSent = ErrorText(
                    summary: "Could not check: \(why.summary) The write may still have been made.", detail: why.detail
                )
            }
        }
    }

    private func deliver(_ operation: GitHub.Operation) async {
        busy = true
        defer { busy = false }
        do {
            try await settle(client.githubSubmit(repository, operation))
        } catch {
            fail(operation.id, error)
        }
    }

    /// Answers land on the kept draft, fenced by the write's id.
    private func fail(_ id: String, _ error: Error) {
        drafts.failed(target, operation: id, error)
    }

    private func settle(_ status: GitHub.OperationStatus) {
        let finished = drafts.settle(target, status)
        if status.phase == "applied" {
            done(status)
        }
        // posted, but the sent draft is still on disk: the sheet stays to
        // say so and to retry the cleanup, rather than closing as if done.
        if finished, !drafts.cleanupPending(target) {
            dismiss()
        }
    }
}

/// The newest text of a draft could not be saved: it lives only in memory
/// until a save succeeds. Shown only for a draft with something to lose.
private struct UnsavedDraft: View {
    let drafts: Drafts

    var body: some View {
        Section {
            VStack(alignment: .leading, spacing: Space.tight) {
                Label("Not saved on this device", systemImage: "exclamationmark.triangle")
                    .font(.body.weight(.semibold))
                    .foregroundStyle(Theme.waiting)
                Text("Your latest changes are only in memory. If the app quits, it reopens with the last saved draft.")
                    .font(.footnote)
                if let reason = drafts.saveError {
                    Text(reason.summary).font(.footnote).foregroundStyle(Theme.inkDim).errorDetail(reason)
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("draft-unsaved")
            Button("Save Again", systemImage: "arrow.clockwise") { drafts.saveAgain() }
                .accessibilityIdentifier("draft-save-again")
        }
    }
}

/// The write was posted, but this device could not remove the sent draft:
/// a relaunch before the removal is saved finds the write pending again
/// and looks it up under its id. Retrying clears it; it does not send.
private struct PostedNotCleared: View {
    let drafts: Drafts
    let cleared: () -> Void

    var body: some View {
        Section {
            VStack(alignment: .leading, spacing: Space.tight) {
                Label("Posted", systemImage: "checkmark.circle")
                    .font(.body.weight(.semibold))
                    .foregroundStyle(Theme.running)
                Text("This device could not clear the sent draft. If the app quits first, it checks GitHub for "
                    + "this write again under its id; it does not post it twice.")
                    .font(.footnote)
                if let reason = drafts.saveError {
                    Text(reason.summary).font(.footnote).foregroundStyle(Theme.inkDim).errorDetail(reason)
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("draft-cleanup-pending")
            Button("Clear Again", systemImage: "arrow.clockwise") {
                if drafts.saveAgain() {
                    cleared()
                }
            }
            .accessibilityIdentifier("draft-clear-again")
        }
    }
}

private extension WriteSheet {
    /// The write a draft asks for, under `id`.
    func operation(_ id: String, _ draft: GitHub.Draft) -> GitHub.Operation {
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
        case "line-comment":
            o = GitHub.Operation(id: id, kind: "review_comment.create")
            o.number = target.number
            o.body = draft.body
            o.path = target.anchor?.path
            o.side = target.anchor?.side
            o.line = target.anchor?.line
            o.commitId = target.anchor?.commit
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
}
