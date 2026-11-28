import EvKit
import SwiftUI

/// The confirmation of Add Turns: the limit now and the one asked for,
/// that it holds for later milestones too, and one button that raises
/// it and continues the Goal (#1866).
struct GoalExtendView: View {
    let adding: GoalExtension
    @Environment(\.dismiss) private var dismiss
    @State private var turns: UInt32 = 0

    /// The snapshot this page confirms: a refreshed one after a stale
    /// refusal replaces it, and the words follow.
    private var offer: GoalExtension.Offer? {
        if case let .offer(offer) = adding.phase {
            return offer
        }
        return nil
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Space.passage) {
                if let offer {
                    summary(offer)
                } else if case let .saving(request) = adding.phase {
                    words(request.fromLimit, request.toLimit, used: nil)
                } else if case let .sending(request) = adding.phase {
                    words(request.fromLimit, request.toLimit, used: nil)
                } else if case let .uncertain(request) = adding.phase {
                    words(request.fromLimit, request.toLimit, used: nil)
                } else if case let .unavailable(reason) = adding.phase {
                    Text(GoalExtension.words(reason)).font(.callout)
                }
                if let notice = adding.notice {
                    Label(notice, systemImage: "exclamationmark.circle")
                        .font(.callout)
                        .foregroundStyle(Theme.waiting)
                        .accessibilityIdentifier("goal-extend-notice")
                }
            }
            .readingSheetColumn()
            .padding(.vertical, Space.block)
        }
        .background(Theme.background)
        .navigationTitle("Add Turns")
        .navigationBarTitleDisplayMode(.inline)
        .safeAreaInset(edge: .bottom, spacing: 0) { action }
        .onAppear { clamp() }
        .onChange(of: offer) { clamp() }
        .onChange(of: adding.phase) {
            if case .raised = adding.phase {
                dismiss()
            }
        }
    }

    private func summary(_ offer: GoalExtension.Offer) -> some View {
        VStack(alignment: .leading, spacing: Space.block) {
            words(offer.limit, offer.limit + turns, used: offer.used)
            // the owner's objective, not the feed's: what is confirmed is
            // the Goal the owner will extend.
            if !offer.objective.isEmpty {
                Text(GoalBar.title(of: offer.objective))
                    .font(.callout)
                    .lineLimit(3)
                    .accessibilityIdentifier("goal-extend-objective")
            }
            Stepper(value: $turns, in: offer.turns) {
                Text(turns == 1 ? "Add 1 turn" : "Add \(turns) turns")
                    .font(.body.weight(.medium))
                    .monospacedDigit()
            }
            .accessibilityIdentifier("goal-extend-stepper")
            Text(Self.after(offer, adding: turns))
                .font(.meta)
                .foregroundStyle(Theme.inkDim)
        }
    }

    /// What the new limit means now and after a milestone: it is the
    /// Goal's limit from now on, not a one-time allowance.
    nonisolated static func after(_ offer: GoalExtension.Offer, adding turns: UInt32) -> String {
        let limit = offer.limit + turns
        let left = limit - min(offer.used, limit)
        let now = left == 1 ? "1 turn" : "\(left) turns"
        return "The Goal continues with \(now) left. The new limit applies after later milestones too: "
            + "each starts with \(limit) turns, not \(offer.limit)."
    }

    private func words(_ from: UInt32, _ to: UInt32, used: UInt32?) -> some View {
        VStack(alignment: .leading, spacing: Space.item) {
            Text("Raise turn limit from \(from) to \(to) and continue")
                .font(.headline)
                .accessibilityIdentifier("goal-extend-summary")
            if let used {
                Text("\(used) of \(from) turns used")
                    .font(.meta)
                    .foregroundStyle(Theme.inkDim)
                    .monospacedDigit()
            }
        }
    }

    private var action: some View {
        Group {
            switch adding.phase {
            case let .offer(offer):
                Button {
                    Task { await adding.raise(by: turns, of: offer) }
                } label: {
                    wide("Raise Turn Limit and Continue").foregroundStyle(Theme.onAccent)
                }
                .buttonStyle(.glassProminent)
                .accessibilityIdentifier("goal-extend-confirm")
            case .saving, .sending:
                Button {} label: { wide("Raising Turn Limit…") }
                    .buttonStyle(.glass)
                    .disabled(true)
            case .uncertain:
                Button { Task { await adding.retry() } } label: {
                    wide("Try Again").foregroundStyle(Theme.onAccent)
                }
                .buttonStyle(.glassProminent)
                .accessibilityIdentifier("goal-extend-retry")
            default:
                EmptyView()
            }
        }
        .readingSheetColumn()
        .padding(.bottom, Space.close)
        .background(Theme.background)
    }

    private func wide(_ title: String) -> some View {
        Text(title)
            .font(.body.weight(.semibold))
            .frame(maxWidth: .infinity)
            .padding(.vertical, Space.tight)
    }

    /// Keeps the count inside the range of the offer shown.
    private func clamp() {
        guard let offer else { return }
        if !offer.turns.contains(turns) {
            turns = offer.suggested
        }
    }
}
