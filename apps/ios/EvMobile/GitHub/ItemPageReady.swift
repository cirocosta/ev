import EvKit
import SwiftUI

/// Marking a draft pull request ready (#1875). Eligibility is read after
/// the detail renders; the write's id is on disk before it leaves, and a
/// lost reply or a relaunch is observed with a read-only status check.
extension ItemPage {
    @ViewBuilder
    func labelAndReadyActions(_ detail: GitHub.Detail, current: Bool) -> some View {
        issueLabelAction(detail.viewer)
        readyAction(detail, current: current)
    }

    @ViewBuilder
    func readyAction(_ detail: GitHub.Detail, current: Bool) -> some View {
        if kind == .pull, capabilities.contains(.pullReady) {
            let key = target("pull-ready")
            if let pending = Drafts.shared.all[key]?.submission {
                // a status check never sends; only Resume of a request the
                // owner recorded and never sent does, under its own id.
                Button("Check Status", systemImage: "arrow.clockwise") {
                    Task { await checkReadyStatus(key, pending.operation) }
                }.disabled(readyBusy)
                if readyNotice?.resumable == true {
                    Button("Resume", systemImage: "play.circle") {
                        Task { await sendReady(key, eligibility: nil) }
                    }.disabled(readyBusy)
                }
                if readyNotice?.forgettable == true {
                    Button("Forget Request", systemImage: "xmark.circle", role: .destructive) {
                        Drafts.shared.remove(key)
                        readyNotice = nil
                        Task { await load() }
                    }.disabled(readyBusy)
                }
            } else if current, detail.item.state == "draft", let eligibility = readyGate.eligibility(for: readyKey) {
                Button("Ready for Review", systemImage: "checkmark.circle") {
                    Task { await sendReady(key, eligibility: eligibility) }
                }.disabled(readyBusy)
            }
        }
    }

    /// The draft on screen as this viewer read it: eligibility is asked
    /// for after the detail renders, never as part of reading it.
    var readyKey: GitHub.ReadyKey? {
        guard kind == .pull, fetch == nil, capabilities.contains(.pullReady), displayed.isCurrent,
              let detail, detail.item.state == "draft", Drafts.shared.all[target("pull-ready")]?.submission == nil
        else { return nil }
        return GitHub.ReadyKey(repository: repository, number: number, viewer: detail.viewer.login)
    }

    func checkReady() async {
        guard let key = readyKey else { return }
        let serial = readyGate.ask(key)
        let check = try? await client.githubPullReady(repository, number: number)
        guard !Task.isCancelled else { return }
        readyGate.apply(key, serial, check)
    }

    private func checkReadyStatus(_ key: GitHub.DraftTarget, _ operation: GitHub.Operation) async {
        guard !readyBusy else { return }
        readyBusy = true
        defer { readyBusy = false }
        do {
            let status = try await client.githubReadyStatus(operation.id)
            await receiveReady(status, for: operation, key: key)
        } catch let error as EvError where error.status == 404 {
            readyNotice = .missing
        } catch {
            readyNotice = .unverified
        }
    }

    /// Sends a new request for `eligibility`, or with nil, the request
    /// in flight again under its id: the owner checks the pull request
    /// and viewer again before it dispatches.
    private func sendReady(_ key: GitHub.DraftTarget, eligibility: GitHub.ReadyEligibility?) async {
        let drafts = Drafts.shared
        let pending = drafts.all[key]?.submission
        guard !readyBusy, capabilities.contains(.pullReady) else { return }
        if let eligibility {
            guard pending == nil, displayed.isCurrent,
                  readyGate.eligibility(for: readyKey) == eligibility else { return }
        } else {
            guard pending?.outcome == .pending, readyNotice?.resumable == true else { return }
        }
        readyBusy = true
        defer { readyBusy = false }
        do {
            try await drafts.submit(key, base: nil, make: { id in
                // only reached for a new request: one in flight is sent as it is.
                var operation = GitHub.Operation.markReady(number: number, eligibility: eligibility!)
                operation.id = id
                return operation
            }, deliver: { operation in
                do {
                    let status = try await client.githubSubmit(repository, operation)
                    await receiveReady(status, for: operation, key: key)
                } catch {
                    drafts.failed(key, operation: operation.id, error)
                    if case let .rejected(message) = drafts.all[key]?.submission?.outcome {
                        drafts.remove(key)
                        readyNotice = .refused(message)
                    } else {
                        readyNotice = .unreachable
                    }
                }
            })
        } catch {
            readyNotice = .refused(ErrorText(error)?.summary ?? "The request could not be saved. Nothing was sent.")
        }
    }

    private func receiveReady(
        _ status: GitHub.OperationStatus, for operation: GitHub.Operation, key: GitHub.DraftTarget
    ) async {
        let drafts = Drafts.shared
        guard status.id == operation.id, drafts.all[key]?.submission?.operation.id == operation.id else {
            readyNotice = .unreachable
            return
        }
        _ = drafts.settle(key, status)
        readyNotice = GitHub.ReadyNotice(status)
        switch status.phase {
        case "applied":
            // the receipt says what this device did, not what the pull
            // request is now: read the detail and every mounted list again.
            await client.forgetGitHubOpenPulls(repository)
            GitHubListWrites.shared.wrote(server: server, repository: repository, kind: .pull)
            await load(afterWrite: true)
        case "rejected":
            drafts.remove(key)
        default:
            break
        }
    }
}
