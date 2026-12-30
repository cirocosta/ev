import EvKit
import SwiftUI

/// A session's details, to read: its title whole, what it is about, its
/// goal and plan when it has them, and where it works and on what. It
/// follows the session while open. What can be done
/// with a session is in its menu; its labels, a detail like the others,
/// are changed from here.
struct SessionSheet: View {
    let model: SessionModel
    var linkedObserve: ((LinkedStatusRequest) async throws -> LinkedStatusResponse)?
    var linkedVerify: ((String) async throws -> SessionInfo)?
    @Environment(SessionsModel.self) private var sessions: SessionsModel?
    @State private var labelling = false
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: Space.passage) {
                    VStack(alignment: .leading, spacing: Space.close) {
                        // whole, on as many lines as it takes: the bar
                        // shows one.
                        Text(model.title)
                            .font(.title3.weight(.semibold))
                            .textSelection(.enabled)
                            .accessibilityAddTraits(.isHeader)
                        if let about = model.info?.about, !about.isEmpty {
                            Text(inlineMarkdown(about))
                                .font(.callout)
                                .foregroundStyle(Theme.inkDim)
                                .textSelection(.enabled)
                        }
                    }
                    if let goal = model.state.goal {
                        part("Goal") {
                            Label(GoalSheet.word(goal.status), systemImage: GoalBar.symbol(goal.status))
                                .font(.callout.weight(.medium))
                                .foregroundStyle(GoalBar.tint(goal.status))
                            Text(GoalBar.title(of: goal.objective))
                                .font(.callout)
                                .textSelection(.enabled)
                        }
                    }
                    if let plan = model.state.checklist {
                        part(plan.title.isEmpty ? "Plan" : plan.title) { steps(plan) }
                    }
                    LinkedSessionsSection(model: model, observe: linkedObserve, verify: linkedVerify)
                    if let sessions, sessions.keepsLabels(model.client.endpoint.baseURL), let info = model.info {
                        if info.canEditLabels {
                            labels(info)
                                .sheet(isPresented: $labelling) {
                                    LabelSheet(model: model, known: sessions.labels(on: model.client.endpoint.baseURL))
                                }
                        } else if !info.labels.isEmpty {
                            part("Labels") {
                                Text(info.labels.map(\.description).joined(separator: ", "))
                                    .font(.callout)
                                    .textSelection(.enabled)
                            }
                        }
                    }
                    let facts = Self.facts(of: model, in: sessions)
                    if !facts.isEmpty {
                        VStack(alignment: .leading, spacing: Space.block) {
                            ForEach(facts) { fact in
                                part(fact.name) {
                                    Text(fact.value)
                                        .font(.callout)
                                        .textSelection(.enabled)
                                }
                                .accessibilityElement(children: .combine)
                            }
                        }
                    }
                    identity
                }
                .readingSheetColumn()
                .padding(.vertical, Space.block)
            }
            .background(Theme.background)
            .navigationTitle("Session Details")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(role: .close) { dismiss() }
                }
            }
        }
        .presentationDetents([.medium, .large])
    }

    /// The machine is the one the page's own client speaks to, by its name
    /// in the lists: an entry read from the server does not name it, and a
    /// list's filter or the default for new sessions may be another.
    static func facts(of model: SessionModel, in sessions: SessionsModel?) -> [SessionInfo.Fact] {
        model.info?.facts(machine: sessions?.name(of: model.client.endpoint.baseURL)) ?? []
    }

    /// The labels, a tap away from changing them.
    private func labels(_ info: SessionInfo) -> some View {
        let names = info.labels.map(\.description).joined(separator: ", ")
        return Button { labelling = true } label: {
            HStack(spacing: Space.close) {
                part("Labels") {
                    Text(names.isEmpty ? "Add labels" : names)
                        .font(.callout)
                        .foregroundStyle(names.isEmpty ? Theme.inkDim : Theme.ink)
                        .multilineTextAlignment(.leading)
                }
                Spacer(minLength: Space.close)
                Image(systemName: "chevron.right")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(Theme.faint)
            }
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Labels")
        .accessibilityValue(names.isEmpty ? "None" : names)
        .accessibilityHint("Changes the labels")
        .accessibilityIdentifier("session-labels")
    }

    /// The plan's steps, each with how it stands.
    private func steps(_ plan: Checklist) -> some View {
        VStack(alignment: .leading, spacing: Space.close) {
            ForEach(Array(plan.steps.enumerated()), id: \.offset) { _, step in
                HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                    Image(systemName: Self.symbol(step.status))
                        .font(.footnote)
                        .foregroundStyle(step.status == .done ? Theme.running : Theme.inkDim)
                        .accessibilityLabel(Self.word(step.status))
                    Text(inlineMarkdown(step.text))
                        .font(.callout)
                        .foregroundStyle(step.status == .pending ? Theme.inkDim : Theme.ink)
                }
                .accessibilityElement(children: .combine)
            }
        }
    }

    /// The session's id, which nothing else on the page can stand for,
    /// with a way to copy it.
    private var identity: some View {
        HStack(alignment: .firstTextBaseline, spacing: Space.close) {
            part("Session ID") {
                Text(model.id)
                    .font(.footnote.monospaced())
                    .foregroundStyle(Theme.inkDim)
                    .textSelection(.enabled)
            }
            Spacer(minLength: Space.close)
            CopyToolbarButton { model.id }
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
                .hitTarget()
                .accessibilityLabel("Copy session ID")
        }
    }

    private func part(_ title: String, @ViewBuilder content: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: Space.tight) {
            Text(title)
                .font(.eyebrow)
                .foregroundStyle(Theme.inkDim)
            content()
        }
    }

    nonisolated static func symbol(_ status: Checklist.Step.Status) -> String {
        switch status {
        case .done: "checkmark.circle.fill"
        case .working: "circle.dotted.circle"
        case .pending: "circle"
        }
    }

    nonisolated static func word(_ status: Checklist.Step.Status) -> String {
        switch status {
        case .done: "Done"
        case .working: "In progress"
        case .pending: "To do"
        }
    }
}
