import EvKit
import SwiftUI

/// The bar under the feed: what waits on you, failed sends, the composer.
struct SessionBar: View {
    let model: SessionModel
    let live: LiveVoice
    @Binding var draft: String
    @Binding var attachments: [Attachment]
    @Binding var answering: Question?
    /// Starts a conversation by voice with this session.
    let startLive: () -> Void
    /// Approvals the server took: the success haptic plays here, since
    /// the card that asked leaves as its answer arrives.
    @State private var approvals = 0
    /// The presented plan being read.
    @State private var reviewing: Reviewed?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(spacing: 8) {
            if model.caughtUp, let approval = model.state.pendingApproval {
                ApprovalPrompt(approval: approval, model: model) { approvals += 1 }
                    .transition(.rise(reduced: reduceMotion))
            }
            if model.caughtUp, let q = model.state.pendingQuestion {
                AttentionBanner(
                    text: q.questions.first?.question ?? "The model has a question",
                    more: q.questions.count - 1,
                    symbol: "questionmark.bubble.fill"
                ) {
                    answering = q
                }
                .transition(.rise(reduced: reduceMotion))
            }
            if let error = model.error {
                // a button, so that it can be reached and dismissed by
                // VoiceOver and a keyboard too.
                Button { model.error = nil } label: {
                    Label(error, systemImage: "exclamationmark.triangle.fill")
                        .font(.meta)
                        .foregroundStyle(Theme.failed)
                        // a few lines at most, and not past the first
                        // accessibility size: at the largest it took half
                        // the screen from the feed it sits under.
                        .lineLimit(3)
                        .dynamicTypeSize(...DynamicTypeSize.accessibility1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, Space.block)
                        .hitTarget()
                }
                .buttonStyle(.plain)
                .accessibilityHint("Dismisses the message")
            }
            ForEach(model.outgoing.filter { $0.failure != nil }) { item in
                UnsentRow(
                    item: item,
                    canEdit: draft.isEmpty && attachments.isEmpty,
                    retry: { model.retry(item) },
                    edit: {
                        // whole, into an empty draft: its images with its words.
                        if let taken = model.takeBack(item) {
                            draft = taken.text
                            attachments = taken.attachments
                        }
                    }
                )
                .transition(.rise(reduced: reduceMotion))
            }
            // a plan stands presented, and the session rests: it can be read.
            if model.caughtUp, model.state.planning, let presented = model.state.proposal, !model.state.isRunning {
                PlanBar { reviewing = Reviewed(revision: presented) }
                    .transition(.rise(reduced: reduceMotion))
            }
            if model.caughtUp, let goal = model.state.goal {
                GoalBar(goal: goal, model: model)
                    .transition(.rise(reduced: reduceMotion))
            }
            // the composer becomes the voice room and comes back: one
            // place at the bottom, for typing or for talking.
            if live.isOn {
                VoiceRoom(live: live, working: model.state.isRunning ? model.state.activity : nil)
                    .transition(.opacity.combined(with: .scale(scale: 0.96, anchor: .bottom)))
            } else {
                Composer(model: model, startLive: startLive, draft: $draft, attachments: $attachments)
                    .transition(.opacity.combined(with: .scale(scale: 0.96, anchor: .bottom)))
            }
        }
        .padding(.horizontal, Space.block)
        .padding(.bottom, Space.close)
        .sensoryFeedback(.success, trigger: approvals)
        .animation(Motion.arrive(reduceMotion), value: model.state.pendingQuestion?.id)
        .animation(Motion.arrive(reduceMotion), value: model.state.goal == nil)
        .animation(Motion.arrive(reduceMotion), value: model.state.proposal)
        .sheet(item: $reviewing) { PlanSheet(model: model, presented: $0.revision) }
        .animation(Motion.arrive(reduceMotion), value: model.state.pendingApproval?.id)
        .animation(Motion.arrive(reduceMotion), value: live.isOn)
    }
}

struct AttentionBanner: View {
    let text: String
    /// How many more questions wait with this one.
    var more = 0
    let symbol: String
    let action: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button(action: action) {
            HStack(spacing: Space.block) {
                Image(systemName: symbol)
                    .foregroundStyle(Theme.waiting)
                    // once on arrival; color and place carry it after.
                    .symbolEffect(.bounce, value: reduceMotion ? "" : text)
                VStack(alignment: .leading, spacing: Space.hair) {
                    Text(inlineMarkdown(text))
                        .font(.subheadline.weight(.medium))
                        .lineLimit(3)
                        .multilineTextAlignment(.leading)
                    if more > 0 {
                        Text("and \(more) more")
                            .font(.meta)
                            .foregroundStyle(Theme.inkDim)
                    }
                }
                Spacer(minLength: Space.close)
                Text("Answer").font(.subheadline.weight(.semibold))
            }
            .padding(.horizontal, Space.card)
            .padding(.vertical, Space.block)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.tint(Theme.waitingGlass).interactive(), in: .rect(cornerRadius: Radius.panel))
    }
}

/// A presented plan, by the revision that was presented.
struct Reviewed: Identifiable {
    let revision: String

    var id: String {
        revision
    }
}
