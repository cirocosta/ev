import EvKit
import SwiftUI

extension ItemPage {
    private var drafts: Drafts {
        .shared
    }

    @ViewBuilder
    func issueLabelAction(_ viewer: GitHub.Viewer) -> some View {
        if shown.isCurrent, kind == .issue, viewer.canEditLabels, capabilities.contains(.labelSelection) {
            Button("Labels", systemImage: "tag") { Task { await editLabels() } }
                .disabled(loadingLabels)
                .accessibilityIdentifier("edit-issue-labels")
        }
    }

    struct IssueLabels: Identifiable {
        let id = UUID()
        let names: Set<String>
    }

    private func editLabels() async {
        guard !loadingLabels, let detail else { return }
        loadingLabels = true
        defer { loadingLabels = false }
        let labelTarget = target("issue-labels")
        do {
            let submission = drafts.all[labelTarget]?.submission
            var current = detail
            if let submission {
                try await checkLabelWrite(submission, target: labelTarget)
                // a fresh baseline lets the next explicit Apply change only what remains.
                current = try await client.githubDetail(repository, kind: .issue, number: number)
            }
            guard current.item.number == number, current.viewer.canEditLabels, let names = current.item.labels else {
                throw GitHubLabelError("Current labels could not be verified.")
            }
            if let submission, let kept = drafts.all[labelTarget]?.submission {
                guard kept.operation.id == submission.operation.id else {
                    throw GitHubLabelError("The label changes were updated. Reopen Labels to check them.")
                }
                drafts.remove(labelTarget)
            }
            editingLabels = IssueLabels(names: Set(names))
        } catch {
            labelNotice = ErrorText(error)
        }
    }

    private func checkLabelWrite(_ submission: GitHub.Submission, target: GitHub.DraftTarget) async throws {
        let operation = submission.operation
        let status: GitHub.OperationStatus
        do {
            status = try await client.githubOperation(operation.id)
        } catch let error as EvError where error.status == 404 && error.code == "not_found" {
            if case .rejected = submission.outcome {
                return
            }
            guard capabilities.contains(.labelSelection),
                  drafts.all[target]?.submission?.operation.id == operation.id
            else { throw GitHubLabelError("The previous changes could not be checked.") }
            // A saved request may have stopped before POST. Resume only this exact operation.
            status = try await client.githubSubmit(repository, operation)
        }
        guard status.id == operation.id, ["applied", "unknown", "rejected"].contains(status.phase) else {
            throw GitHubLabelError("GitHub is still applying the previous changes. Try again shortly.")
        }
    }

    func applyLabels(_ names: Set<String>, from initial: Set<String>) async throws {
        let additions = names.subtracting(initial).sorted()
        let removals = initial.subtracting(names).sorted()
        let count = additions.count + removals.count
        guard count > 0 else { return }
        guard count <= 20 else { throw GitHubLabelError("Change up to 20 labels at a time.") }
        let labelTarget = target("issue-labels")
        guard capabilities.contains(.labelSelection), drafts.all[labelTarget]?.submission == nil else {
            throw GitHubLabelError("Reopen Labels to check the current issue.")
        }
        var notice: ErrorText?
        try await drafts.submit(labelTarget, base: nil, make: { id in
            var operation = GitHub.Operation(id: id, kind: "issue.labels.update")
            operation.number = number
            operation.add = additions
            operation.remove = removals
            return operation
        }, deliver: { operation in
            do {
                let status = try await client.githubSubmit(repository, operation)
                guard status.id == operation.id else { throw URLError(.cannotParseResponse) }
                _ = drafts.settle(labelTarget, status)
                if status.phase == "rejected" || status.phase == "unknown" {
                    notice = ErrorText(summary: status.error?.message ?? "Reopen Labels to check which changes landed.")
                } else if status.phase != "applied" {
                    notice = "GitHub is still applying the changes. Reopen Labels to check."
                }
            } catch {
                drafts.failed(labelTarget, operation: operation.id, error)
                notice = ErrorText(summary: "Could not verify the changes. Reopen Labels to check.")
            }
        })
        await client.forgetGitHubOpen(
            GitHub.ListQuery(server: server, repository: repository, kind: .issue, state: "open")
        )
        await load()
        labelNotice = notice
    }

    func issueLink(
        _ detail: GitHub.Detail
    ) -> (input: EvClient.GitHubIssueInput, repository: EvClient.Repository)? {
        guard let input = EvClient.GitHubIssueInput(
            number: number,
            address: detail.item.htmlUrl,
            repository: repository
        )
        else { return nil }
        return (
            input,
            EvClient.Repository(url: input.repositoryURL.absoluteString, branch: detail.viewer.defaultBranch ?? "")
        )
    }
}
