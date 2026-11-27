import EvKit
import SwiftUI

extension WriteSheet {
    var isNewPull: Bool {
        target.purpose == "new-pull"
    }

    func didDismissLabelPicker() {
        repairLabels = nil
        if completedInPicker {
            dismiss()
        }
    }

    func labelPicker() -> some View {
        GitHubLabelPicker(
            selected: repairLabels ?? Set(draft?.pullLabels ?? []),
            confirmTitle: repairLabels == nil ? "Done" : "Apply",
            onlySelected: repairLabels != nil,
            load: { try await client.githubLabels(repository, page: $0) },
            confirm: { names in
                guard names.count <= 20 else { throw GitHubLabelError("Choose up to 20 labels.") }
                if repairLabels != nil {
                    if !names.isEmpty {
                        try await repairPullLabels(names)
                    }
                } else {
                    change { $0.editPull(labels: names) }
                }
            }
        )
    }

    var supportsLabels: Bool {
        capabilities.contains(.labelSelection) && mayEditLabels
    }

    func createdPull(_ pull: GitHub.Receipt, draft: GitHub.Draft) -> some View {
        Section {
            Label("Pull request #\(pull.number ?? 0) created", systemImage: "checkmark.circle")
            if let notice = draft.pullLabelNotice {
                Text(notice).font(.footnote).foregroundStyle(Theme.inkDim)
            }
            if draft.submission?.outcome != .pending {
                if supportsLabels {
                    Button("Review Labels", systemImage: "tag") { Task { await reviewPullLabels(pull) } }
                        .disabled(busy)
                }
                Button("Open Pull Request", systemImage: "arrow.up.right") {
                    drafts.remove(target)
                    completed?(GitHub.OperationStatus(id: "", phase: "applied", receipt: pull))
                    dismiss()
                }
                .disabled(busy)
            }
        }
        .accessibilityIdentifier("created-pull-labels")
    }

    private func reviewPullLabels(_ pull: GitHub.Receipt) async {
        guard let number = pull.number, !busy else { return }
        busy = true
        notSent = nil
        defer { busy = false }
        do {
            let latest = try await client.githubDetail(repository, kind: .pull, number: number)
            guard latest.item.number == number, latest.viewer.canEditLabels, let labels = latest.item.labels else {
                throw GitHubLabelError("Current labels could not be verified.")
            }
            let present = Set(labels.map { $0.lowercased() })
            repairLabels = Set((draft?.pullLabels ?? []).filter { !present.contains($0.lowercased()) })
            if draft?.submission?.operation.kind == "pull.labels.add" {
                change { $0.abandon() }
            }
            choosingLabels = true
        } catch {
            notSent = ErrorText(error)
        }
    }

    private func repairPullLabels(_ names: Set<String>) async throws {
        guard let number = draft?.createdPull?.number, let repairLabels, names.isSubset(of: repairLabels),
              draft?.submission == nil, supportsLabels, !busy
        else { throw GitHubLabelError("Reopen Labels to check the current pull request.") }
        try await drafts.submit(target, base: base, make: { id in
            var operation = GitHub.Operation(id: id, kind: "pull.labels.add")
            operation.number = number
            operation.add = names.sorted()
            return operation
        }, deliver: deliver)
    }

    var pullFields: some View {
        Section {
            branchField(
                "Compare Branch", field: .head, value: { draft?.pullHead ?? "" },
                set: { value in change(typing: true) { $0.editPull(head: value) } }
            )
            branchField(
                "Base Branch", field: .base, value: { draft?.pullBase ?? defaultBranch ?? "" },
                set: { value in change(typing: true) { $0.editPull(base: value) } }
            )
            if supportsLabels || draft?.pullLabels != nil {
                HStack {
                    Button {
                        typing = nil
                        choosingLabels = true
                    } label: {
                        Label("Labels", systemImage: "tag")
                    }
                    .disabled(!supportsLabels || draft?.submission?.outcome == .pending || draft?.isUnknown == true)
                    .accessibilityIdentifier("choose-pull-labels")
                    Spacer()
                    if let labels = draft?.pullLabels {
                        Text("\(labels.count) selected").foregroundStyle(Theme.inkDim)
                    }
                }
                if !supportsLabels, draft?.pullLabels != nil, draft?.submission == nil {
                    Button("Clear Labels") { change { $0.editPull(labels: []) } }
                    Text("The paired server or GitHub account cannot add labels here.")
                        .font(.footnote).foregroundStyle(Theme.inkDim)
                }
            }
            Toggle("Draft Pull Request", isOn: Binding {
                draft?.pullIsDraft ?? true
            } set: { value in
                change { $0.editPull(isDraft: value) }
            })
        } footer: {
            Text("The compare branch must already be on GitHub.")
        }
        .listRowBackground(Theme.raised)
    }

    private func branchField(
        _ label: String, field: Field,
        value: @escaping @MainActor @Sendable () -> String,
        set: @escaping @MainActor @Sendable (String) -> Void
    ) -> some View {
        TextField(label, text: Binding(get: value, set: set))
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .focused($typing, equals: field)
            .accessibilityIdentifier(field == .head ? "composer-head" : "composer-base")
    }

    func pullBranches(_ draft: GitHub.Draft) -> (String, String) {
        (
            (draft.pullHead ?? "").trimmingCharacters(in: .whitespacesAndNewlines),
            (draft.pullBase ?? defaultBranch ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        )
    }
}
