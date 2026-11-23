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
                    .foregroundStyle(.tint)
                    // once, as it becomes ready.
                    .symbolEffect(.bounce, value: reduceMotion ? 0 : 1)
                    .frame(width: 20)
                VStack(alignment: .leading, spacing: Space.hair) {
                    Text("Plan ready")
                        .font(.subheadline.weight(.medium))
                    Text("Read it, then implement it or ask for changes")
                        .font(.meta)
                        .foregroundStyle(Theme.inkDim)
                        .lineLimit(1)
                }
                Spacer(minLength: Space.close)
                Text("Review").font(.subheadline.weight(.semibold))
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
/// since the model presented it cannot be accepted, and says so.
struct PlanSheet: View {
    let model: SessionModel
    /// The revision the model presented.
    let presented: String
    @Environment(\.dismiss) private var dismiss
    @State private var draft: Draft = .loading
    @State private var accepting = false
    @State private var refusal: String?

    enum Draft {
        case loading
        case loaded(FileContent)
        case failed(String)
    }

    var body: some View {
        NavigationStack {
            Group {
                switch draft {
                case .loading:
                    ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
                case let .failed(reason):
                    ContentUnavailableView(
                        "Can't Read the Plan", systemImage: "exclamationmark.triangle", description: Text(reason)
                    )
                case let .loaded(file):
                    ScrollView {
                        MarkdownText(source: file.content)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding()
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
        .presentationDetents([.large])
        .task { await load() }
        .interactiveDismissDisabled(accepting)
    }

    @ViewBuilder
    private var footer: some View {
        if case let .loaded(file) = draft {
            let current = file.version == presented
            VStack(spacing: Space.close) {
                if let refusal {
                    Text(refusal)
                        .font(.meta)
                        .foregroundStyle(Theme.failed)
                        .frame(maxWidth: .infinity, alignment: .leading)
                } else if !current {
                    Text("The draft changed after it was presented. Ask for it to be presented again.")
                        .font(.meta)
                        .foregroundStyle(Theme.inkDim)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                Button {
                    accept(file)
                } label: {
                    Group {
                        if accepting {
                            ProgressView()
                        } else {
                            Text("Implement")
                        }
                    }
                    .font(.body.weight(.semibold))
                    .frame(maxWidth: .infinity, minHeight: 28)
                }
                .buttonStyle(.glassProminent)
                .disabled(!current || accepting)
                Text("It works turn after turn until the plan is done.")
                    .font(.meta)
                    .foregroundStyle(Theme.faint)
            }
            .padding(.horizontal, Space.card)
            .padding(.bottom, Space.close)
        }
    }

    private func load() async {
        do {
            draft = try await .loaded(model.client.file(model.id, path: PlanState.draft(of: model.id)))
        } catch {
            draft = .failed(error.localizedDescription)
        }
    }

    private func accept(_ file: FileContent) {
        accepting = true
        refusal = nil
        Task {
            refusal = await model.accept(plan: file)
            accepting = false
            if refusal == nil {
                dismiss()
            }
        }
    }
}
