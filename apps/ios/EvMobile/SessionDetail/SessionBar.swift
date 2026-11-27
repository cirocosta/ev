import EvKit
import SwiftUI

/// The bar under the feed: what waits on you, failed sends, the composer.
struct SessionBar: View {
    let model: SessionModel
    let live: LiveVoice
    @Binding var draft: String
    @Binding var attachments: [Attachment]
    @Binding var answering: Question?
    var supportsPlanFeedback: () -> Bool = { false }
    /// Starts a conversation by voice with this session.
    let startLive: () -> Void
    /// Approvals the server took: the success haptic plays here, since
    /// the card that asked leaves as its answer arrives.
    @State private var approvals = 0
    /// Images the composer is uploading into the draft.
    @State private var uploads = 0
    @State private var planDraft: Composer.PlanDraft?
    @State private var goalDraft: UUID?
    @State private var planRequest: UUID?
    /// The presented plan being read.
    @State private var reviewing: Reviewed?
    /// Whether the composer has the keyboard.
    @State private var typing = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.verticalSizeClass) private var heightClass

    private func canTakeBack(_ item: SessionModel.Outgoing) -> Bool {
        Self.canRestore(planPending: planRequest != nil, planSelected: planDraft != nil,
                        goalSelected: goalDraft != nil, restoringPlan: item.planningReceipt != nil,
                        matchingPlan: item.planningReceipt.map { planDraft == .receipt($0) } == true)
            && Composer.canTakeBack(draft: draft, attached: attachments.count, pending: uploads)
    }

    nonisolated static func canRestore(
        planPending: Bool, planSelected: Bool, goalSelected: Bool, restoringPlan: Bool, matchingPlan: Bool = false
    ) -> Bool {
        !planPending && (!planSelected || matchingPlan) && (!goalSelected || restoringPlan)
    }

    var body: some View {
        // with the keyboard up on a phone held sideways, or at the
        // largest sizes, the words and Send have the little height there
        // is: what only informs steps aside until the keyboard goes (#1542).
        let yields = typing && (heightClass == .compact || typeSize >= .accessibility3)
        VStack(spacing: 8) {
            if model.caughtUp, let approval = model.state.pendingApproval {
                ApprovalPrompt(approval: approval, model: model) { approvals += 1 }
                    .transition(.rise(reduced: reduceMotion))
            }
            if !yields, let q = model.waitingQuestion {
                AttentionBanner(
                    text: q.questions.first?.question ?? "The model has a question",
                    more: q.questions.count - 1
                ) {
                    answering = q
                }
                .transition(.rise(reduced: reduceMotion))
            }
            if !yields, live.needsNativeUpdate {
                Label("Using voice on this device. Update ev for native Live Voice.", systemImage: "info.circle")
                    .font(.meta)
                    .foregroundStyle(Theme.inkDim)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, Space.block)
                    .accessibilityIdentifier("voice-native-update")
            }
            if !yields, let error = model.error {
                SessionErrorLine(text: error) { model.error = nil }
                if error.summary == SessionModel.controlRefusal {
                    Button("Take Control") { Task { await model.takeControl() } }
                        .disabled(model.claiming)
                        .font(.meta.weight(.semibold))
                        .padding(.horizontal, Space.block)
                        .accessibilityIdentifier("take-control")
                }
            }
            ForEach(model.outgoing.filter { $0.failure != nil }) { item in
                UnsentRow(
                    item: item,
                    canEdit: canTakeBack(item),
                    retry: { model.retry(item) },
                    edit: {
                        // whole, into an empty draft: its images with its words.
                        guard canTakeBack(item) else { return }
                        if let taken = model.takeBack(item) {
                            goalDraft = nil
                            planDraft = taken.planningReceipt.map(Composer.PlanDraft.receipt)
                            draft = taken.text
                            attachments = taken.attachments
                        }
                    },
                    dismiss: { _ = model.takeBack(item, forEditing: false) }
                )
                .transition(.rise(reduced: reduceMotion))
            }
            // a plan stands presented, and the session rests: it can be read.
            if model.caughtUp, !yields, model.state.planning, let presented = model.state.proposal,
               !model.state.isRunning
            {
                PlanBar { reviewing = Reviewed(revision: presented) }
                    .transition(.rise(reduced: reduceMotion))
            }
            if model.caughtUp, !yields, let goal = model.state.goal {
                GoalBar(goal: goal, model: model)
                    .transition(.rise(reduced: reduceMotion))
            }
            // one composer, whether or not a conversation by voice runs:
            // the room's controls join its row, and what is typed, its
            // focus and its keyboard stay through the room's coming and
            // going.
            Composer(
                model: model,
                startLive: startLive,
                live: live,
                draft: $draft,
                planDraft: $planDraft,
                aim: $goalDraft,
                planRequest: $planRequest,
                attachments: $attachments,
                pending: $uploads,
                typing: $typing,
                // the banner above stepped aside: its way in moves into the card.
                answer: yields ? model.waitingQuestion.map { q in { answering = q } } : nil
            )
        }
        .padding(.horizontal, Space.card)
        .padding(.bottom, Space.close)
        .modifier(KeyboardClearance())
        .sensoryFeedback(.success, trigger: approvals)
        .animation(Motion.arrive(reduceMotion), value: model.waitingQuestion?.id)
        .animation(Motion.arrive(reduceMotion), value: model.state.goal == nil)
        .animation(Motion.arrive(reduceMotion), value: model.state.proposal)
        .sheet(item: $reviewing) {
            PlanSheet(model: model, presented: $0.revision, supportsFeedback: supportsPlanFeedback)
        }
        .animation(Motion.arrive(reduceMotion), value: model.state.pendingApproval?.id)
    }
}

struct AttentionBanner: View {
    let text: String
    /// How many more questions wait with this one.
    var more = 0
    let action: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.verticalSizeClass) private var heightClass

    var body: some View {
        // at accessibility sizes Answer goes under the question, which then
        // has the banner's width, rather than a word or two a line. held
        // sideways there is width and no height: one line, beside Answer.
        let short = typeSize.isAccessibilitySize && heightClass == .compact
        let large = typeSize.isAccessibilitySize && !short
        let line = large
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: Space.close))
            : AnyLayout(HStackLayout(spacing: Space.block))
        Button(action: action) {
            line {
                HStack(spacing: Space.block) {
                    Image(systemName: "questionmark.bubble.fill")
                        .foregroundStyle(Theme.waiting)
                        // once on arrival; color and place carry it after.
                        .symbolEffect(.bounce, value: reduceMotion ? "" : text)
                    VStack(alignment: .leading, spacing: Space.hair) {
                        Text(inlineMarkdown(text))
                            .font(.subheadline.weight(.medium))
                            // the whole question is a tap away, in its sheet.
                            .lineLimit(typeSize.isAccessibilitySize ? 1 : 3)
                            .multilineTextAlignment(.leading)
                        if more > 0 {
                            Text("and \(more) more")
                                .font(.meta)
                                .foregroundStyle(Theme.inkDim)
                        }
                    }
                }
                if !large {
                    Spacer(minLength: Space.close)
                }
                Text("Answer").font(.subheadline.weight(.semibold))
            }
            .frame(maxWidth: .infinity, alignment: .leading)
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

/// What went wrong, above the composer, until it is dismissed. A few
/// lines at most, so it does not take the feed; a tap on them shows the
/// whole message, and Dismiss is a button of its own, so reading it does
/// not throw it away (#1542).
struct SessionErrorLine: View {
    let text: ErrorText
    let dismiss: () -> Void
    @State private var reading = false
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        Button {
            reading = true
        } label: {
            Label(text.summary, systemImage: "exclamationmark.triangle.fill")
                .font(.meta)
                .foregroundStyle(Theme.failed)
                // a few lines at most, and not past the first
                // accessibility size: at the largest it took half the
                // screen from the feed it sits under. one line at
                // accessibility sizes: the whole is a tap away.
                .lineLimit(typeSize.isAccessibilitySize ? 1 : 3)
                .dynamicTypeSize(...DynamicTypeSize.accessibility1)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.leading, Space.block)
                .hitTarget()
        }
        .buttonStyle(.plain)
        .errorDetail(text, hint: "Shows the whole message")
        // room for the x, which lies over it rather than beside it: its
        // 44 point target, centred on the first line, overlaps the space
        // around the row instead of making the row taller.
        .padding(.trailing, 44)
        .overlay(alignment: Alignment(horizontal: .trailing, vertical: .firstTextBaseline)) {
            Button("Dismiss", systemImage: "xmark", action: dismiss)
                .labelStyle(.iconOnly)
                .font(.meta.weight(.semibold))
                // as large as the words, and no larger.
                .dynamicTypeSize(...DynamicTypeSize.accessibility1)
                .foregroundStyle(Theme.inkDim)
                .frame(width: 44, height: 44)
                .contentShape(.rect)
                .buttonStyle(.plain)
                .accessibilityIdentifier("error-dismiss")
        }
        .alert("Something went wrong", isPresented: $reading) {
            Button("Dismiss", action: dismiss)
            Button("Keep", role: .cancel) {}
        } message: {
            // the whole message, and the raw error under it.
            Text(text.whole)
        }
    }
}
