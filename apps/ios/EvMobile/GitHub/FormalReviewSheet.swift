import EvKit
import SwiftUI

struct FormalReviewSheet: View {
    let client: EvClient
    let repository: GitHub.Repository
    let server: URL
    let number: Int
    let head: String
    let isOwner: () -> Bool
    let refreshHead: () async -> String?
    let refreshDiscussion: () async -> String?
    @Environment(\.dismiss) private var dismiss
    @State private var target: GitHub.DraftTarget?
    @State private var busy = false
    @State private var notice: String?
    @State private var reportedHead: String?
    @State private var needsFreshChanges = false
    @State private var summaryTooLong = false
    @State private var postedHead: String?
    @State private var currentHeadAfterPost: String?
    private let drafts = Drafts.shared

    var body: some View {
        NavigationStack {
            Form {
                Section("Pull Request") {
                    Text("\(repository.fullName) #\(String(number))")
                    revision("Reviewed Commit", sha: postedHead ?? draft?.reviewHead ?? head)
                    if let currentHeadAfterPost, currentHeadAfterPost != postedHead {
                        revision("Current Commit", sha: currentHeadAfterPost)
                    } else if postedHead == nil, let draft, draft.reviewHead != head {
                        revision("Commit in Changes", sha: head)
                    }
                    if postedHead == nil, let reportedHead, reportedHead != head {
                        revision("Last Checked Commit", sha: reportedHead)
                    }
                }
                if let target, let draft, postedHead == nil {
                    Section {
                        Picker("Disposition", selection: Binding(
                            get: { self.draft?.reviewEvent ?? "COMMENT" },
                            set: { event in edit(target) { $0.reviewEvent = event } }
                        )) {
                            Text("Comment").tag("COMMENT")
                            Text("Approve").tag("APPROVE")
                            Text("Request Changes").tag("REQUEST_CHANGES")
                        }
                        TextField("Review summary", text: Binding(
                            get: { self.draft?.body ?? "" },
                            set: { text in edit(target) { $0.body = text } }
                        ), axis: .vertical)
                            .lineLimit(4 ... 10)
                            .accessibilityIdentifier("review-summary")
                    } footer: {
                        if summaryTooLong {
                            Text("Use 60,000 characters or fewer.").foregroundStyle(Theme.failed)
                        } else {
                            Text(draft.reviewEvent == "APPROVE" ? "Summary optional" : "Summary required")
                        }
                    }
                    .disabled(frozen || busy)
                    if frozen, let id = draft.submission?.operation.id {
                        Button("Check Status") { Task { await check(target, id: id) } }.disabled(busy)
                    } else {
                        if !needsFreshChanges, draft.reviewHead != head {
                            Button("Use Commit in Changes") { edit(target) { $0.reviewHead = head } }.disabled(busy)
                        }
                        Button("Refresh Changes") {
                            Task {
                                guard !busy, isOwner() else { return }
                                busy = true
                                needsFreshChanges = true
                                defer { busy = false }
                                if let refreshed = await refreshHead() {
                                    if refreshed == head {
                                        reportedHead = nil
                                        needsFreshChanges = false
                                        notice = nil
                                    } else {
                                        dismiss()
                                    }
                                } else {
                                    notice = "Could not refresh Changes. Try again before submitting."
                                }
                            }
                        }.disabled(busy)
                    }
                }
                ForEach(otherUnresolved, id: \.target) { previous in
                    if let id = previous.submission?.operation.id {
                        Button("Check Status (\(previous.target.account ?? "previous account"))") {
                            Task { await check(previous.target, id: id) }
                        }
                        .disabled(busy)
                    }
                }
                if let notice {
                    Text(notice).accessibilityAddTraits(.updatesFrequently)
                }
                if busy {
                    ProgressView()
                }
            }
            .scrollContentBackground(.hidden)
            .background { Theme.background.ignoresSafeArea() }
            .scrollDismissesKeyboard(.interactively)
            .navigationTitle("Review")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { dismiss() }
                }
                if let target, postedHead == nil, !frozen {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Submit Review") { Task { await submit(target) } }
                            .disabled(!canSubmit)
                            .accessibilityIdentifier("submit-formal-review")
                    }
                }
            }
        }
        .task { await loadAccount() }
        .onDisappear { drafts.flushNow() }
    }

    private func revision(_ label: LocalizedStringKey, sha: String) -> some View {
        LabeledContent(label) {
            Text(sha.prefix(12)).font(.footnote.monospaced())
        }
        .accessibilityValue(sha)
        .contextMenu {
            Button("Copy Commit", systemImage: "document.on.document") { UIPasteboard.general.string = sha }
        }
    }

    private var otherUnresolved: [GitHub.Draft] {
        drafts.all.values.filter {
            $0.target != target && $0.target.purpose == "review" && $0.target.server == server.absoluteString
                && $0.target.repository == repository.fullName.lowercased() && $0.target.number == number
                && ($0.isUnknown || $0.submission?.outcome == .pending)
        }.sorted { ($0.target.account ?? "") < ($1.target.account ?? "") }
    }

    private var draft: GitHub.Draft? {
        target.map { drafts.draft($0, base: nil) }
    }

    private var frozen: Bool {
        draft?.isUnknown == true || draft?.submission?.outcome == .pending
    }

    private var canSubmit: Bool {
        guard let draft, !busy, !needsFreshChanges, draft.reviewHead == head else { return false }
        return draft.reviewEvent == "APPROVE" || !draft.body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    private func loadAccount() async {
        do {
            let connection = try await client.githubConnection()
            guard isOwner(), !Task.isCancelled else { return }
            let target = GitHub.DraftTarget(
                server: server,
                repository: repository,
                purpose: "review",
                kind: .pull,
                number: number,
                account: connection.login.lowercased()
            )
            if drafts.draft(target, base: nil).reviewHead == nil {
                edit(target) { $0.reviewHead = head }
            }
            if case let .conflict(current) = drafts.all[target]?.submission?.outcome {
                reportedHead = current.headSha
                needsFreshChanges = drafts.all[target]?.reviewHead == head && current.headSha != head
            }
            self.target = target
        } catch {
            notice = "Could not verify the GitHub account on this owner."
        }
    }

    private func edit(_ target: GitHub.DraftTarget, change: (inout GitHub.Draft) -> Void) {
        let previous = drafts.draft(target, base: nil)
        var draft = previous
        change(&draft)
        let bodyChanged = !draft.body.utf8.elementsEqual(previous.body.utf8)
        // UIKit can publish the same text again as the editor loses focus.
        guard bodyChanged || draft != previous else { return }
        if bodyChanged {
            summaryTooLong = false
        }
        draft.revision += 1
        drafts.type(draft)
    }

    private func submit(_ target: GitHub.DraftTarget) async {
        guard target == self.target, canSubmit, !frozen, isOwner(),
              let draft = drafts.all[target], let pinned = draft.reviewHead else { return }
        // The owner's wire limit counts Unicode scalars, including combining marks.
        summaryTooLong = draft.body.unicodeScalars.prefix(60001).count > 60000
        guard !summaryTooLong else { return }
        busy = true
        defer { busy = false }
        do {
            try await drafts.submit(target, base: nil, make: { id in
                var operation = GitHub.Operation(id: id, kind: "review.create")
                operation.number = number
                operation.commitId = pinned
                operation.event = draft.reviewEvent ?? "COMMENT"
                operation.reviewLogin = target.account
                operation.body = draft.body
                return operation
            }, deliver: { operation in
                guard isOwner() else {
                    let failure = GitHub.Failure(code: "owner_changed", message: "The owner changed. Nothing was sent.")
                    _ = drafts.settle(
                        target,
                        GitHub.OperationStatus(id: operation.id, phase: "rejected", error: failure)
                    )
                    notice = failure.message
                    return
                }
                do {
                    try await settle(target, client.githubSubmit(repository, operation))
                } catch {
                    uncertain(target, operation.id, error)
                }
            })
        } catch {
            notice = "The draft could not be saved. Nothing was sent."
        }
    }

    private func check(_ target: GitHub.DraftTarget, id: String) async {
        guard !busy, isOwner() else { return }
        busy = true
        defer { busy = false }
        do {
            try await settle(target, client.githubOperation(id))
        } catch let error as EvError where error.status == 404 && error.code == "not_found" {
            // the owner keeps every admitted write, so it never admitted this
            // one. The same id is the safe retry: the owner admits it once and
            // checks the account and head again before its one POST.
            guard let operation = drafts.all[target]?.submission?.operation,
                  operation.id.caseInsensitiveCompare(id) == .orderedSame, isOwner() else { return }
            do {
                try await settle(target, client.githubSubmit(repository, operation))
            } catch {
                uncertain(target, id, error)
            }
        } catch {
            uncertain(target, id, error)
        }
    }

    private func settle(_ target: GitHub.DraftTarget, _ status: GitHub.OperationStatus) {
        guard let operation = drafts.all[target]?.submission?.operation,
              operation.id.caseInsensitiveCompare(status.id) == .orderedSame else { return }
        let sha = operation.commitId ?? head
        if drafts.settle(target, status) {
            if self.target == target {
                postedHead = sha
            }
            notice = "Review submitted for \(sha.prefix(12))."
            // conversation may be slow even after the owner confirmed the write.
            Task {
                guard isOwner() else { return }
                let current = await refreshDiscussion()
                if self.target == target, postedHead == sha, isOwner() {
                    currentHeadAfterPost = current
                }
            }
        } else {
            if self.target == target, let sha = status.current?.headSha, !sha.isEmpty {
                reportedHead = sha
                needsFreshChanges = true
            }
            notice = status.error?.message ?? "Check status before submitting again."
        }
    }

    private func uncertain(_ target: GitHub.DraftTarget, _ id: String, _ error: Error) {
        guard drafts.all[target]?.submission?.operation.id.caseInsensitiveCompare(id) == .orderedSame else { return }
        drafts.failed(target, operation: id, error)
        notice = "Outcome unknown. Check status on this owner."
    }
}
