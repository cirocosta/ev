import EvKit
import SwiftUI

/// A session's goal, whole: how it stands, what it has reached so far,
/// the step it is on, why it stopped when it did, and the objective in
/// full. The bar above the composer shows a line of this.
struct GoalSheet: View {
    /// The goal as it was when the sheet opened; the session's own is
    /// read while it has one, so the sheet follows the work.
    let goal: Goal
    let model: SessionModel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Every milestone is listed, not only the latest few.
    @State private var all = false
    /// Adding turns to a Goal its turn limit stopped, as the owner allows.
    @State private var adding: GoalExtension
    @State private var confirming = false

    init(goal: Goal, model: SessionModel) {
        self.goal = goal
        self.model = model
        _adding = State(initialValue: GoalExtension(client: model.client, session: model.id))
    }

    private var now: Goal {
        model.state.goal ?? goal
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: Space.passage) {
                    standing
                    extensionNote
                    if now.status == .working, let step = model.state.checklist?.current {
                        part("Now") {
                            Text(inlineMarkdown(step.text)).font(.callout)
                        }
                    }
                    if !reached.isEmpty {
                        part(now.milestones == 1 ? "Milestone" : "Milestones") { milestones }
                    }
                    if !why.isEmpty {
                        part(now.status == .done ? "Result" : "Why") {
                            Text(inlineMarkdown(why))
                                .font(.callout)
                                .textSelection(.enabled)
                        }
                    }
                    part("Objective") {
                        MarkdownText(source: now.objective)
                            .textSelection(.enabled)
                    }
                    // giving the goal up ends it, so it sits apart from the
                    // action below, at the end of what there is to read.
                    if now.status != .done, now.status != .spent {
                        Button("Clear Goal", role: .destructive) { act(.clearGoal) }
                            .font(.callout)
                            .padding(.vertical, 14)
                            .contentShape(.rect)
                            .padding(.vertical, -14)
                    }
                }
                .readingSheetColumn()
                .padding(.vertical, Space.block)
            }
            .background(Theme.background)
            .navigationTitle("Goal")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(role: .close) { dismiss() }
                }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) { actions }
            .navigationDestination(isPresented: $confirming) { GoalExtendView(adding: adding) }
        }
        // read again as the Goal stops, or is another: only the owner says
        // whether more turns would help, never `.spent` alone, and only
        // for the Goal shown here.
        .task(id: "\(now.status)\n\(now.id)") {
            if now.status == .spent {
                await adding.load(showing: now.id)
            }
        }
        // a request kept from a lost reply, whatever the Goal shows: if it
        // went through, the Goal is no longer spent.
        .task { await adding.recover() }
        .tint(Theme.goalMode)
        .presentationDetents([.medium, .large])
    }

    /// How it stands, what it has reached, and what a goal does, said
    /// once. No count of turns: the turns a goal may take are a limit on
    /// work that gets nowhere, not a distance to its end.
    private var standing: some View {
        let statusLine = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: Space.tight))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: Space.close))
        return VStack(alignment: .leading, spacing: Space.item) {
            statusLine {
                Label(Self.word(now.status), systemImage: GoalBar.symbol(now.status))
                    .font(.headline)
                    .foregroundStyle(GoalBar.tint(now.status))
                if !typeSize.isAccessibilitySize {
                    Spacer(minLength: 0)
                }
                if now.milestones > 0 {
                    Text(Self.reached(now.milestones))
                        .font(.aside)
                        .foregroundStyle(Theme.inkDim)
                        .monospacedDigit()
                        .contentTransition(.numericText())
                }
            }
            if now.status == .working {
                Text("The session works on by itself, a turn after another, until the goal is met.")
                    .font(.meta)
                    .foregroundStyle(Theme.inkDim)
            }
        }
        .accessibilityElement(children: .combine)
    }

    /// The milestones at hand, newest first.
    private var reached: [Milestone] {
        model.state.milestones.reversed()
    }

    /// What the goal has achieved, newest first: the latest few, and the
    /// rest on request, since a goal that never ends reaches many.
    private var milestones: some View {
        VStack(alignment: .leading, spacing: Space.block) {
            ForEach(all ? reached : Array(reached.prefix(Self.shown))) { milestone in
                HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                    Image(systemName: "checkmark.circle.fill")
                        .font(.callout)
                        // each one was reached: green, as done is.
                        .foregroundStyle(Theme.running)
                        .accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: Space.hair) {
                        Text(inlineMarkdown(milestone.text))
                            .font(.callout)
                            .textSelection(.enabled)
                        if let when = EvTime.parse(milestone.time) {
                            // said again as time passes: "now" must not
                            // still be there a minute later.
                            TimelineView(.periodic(from: .now, by: 20)) { _ in
                                Text(when, format: .relative(presentation: .named))
                                    .font(.meta)
                                    .foregroundStyle(Theme.inkDim)
                            }
                        }
                    }
                }
            }
            if !all, reached.count > Self.shown {
                Button("Show All \(now.milestones)") { withAnimation(Motion.toggle(reduceMotion)) { all = true } }
                    .font(.callout)
                    .padding(.vertical, 14)
                    .contentShape(.rect)
                    .padding(.vertical, -14)
            }
        }
    }

    /// How many milestones show before the rest are asked for.
    private static let shown = 4

    nonisolated static func reached(_ count: Int) -> String {
        count == 1 ? "1 milestone" : "\(count) milestones"
    }

    private func part(_ title: String, @ViewBuilder content: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: Space.item) {
            Text(title)
                .font(.eyebrow)
                .foregroundStyle(Theme.inkDim)
                .accessibilityAddTraits(.isHeader)
            content()
        }
    }

    private var why: String {
        now.reason.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// The one thing to do next, full width under the thumb, as on the
    /// question's sheet. What scrolls under it fades out, not cut mid-line.
    private var actions: some View {
        VStack(spacing: 0) {
            LinearGradient(colors: [Theme.background.opacity(0), Theme.background], startPoint: .top, endPoint: .bottom)
                .frame(height: Space.passage)
                .allowsHitTesting(false)
            VStack(spacing: Space.close) {
                // apart from offering new turns, and whatever the Goal
                // shows: checking sends the saved operation, never a new one.
                if case .uncertain = adding.phase {
                    Button { confirming = true } label: {
                        wide("Check Saved Request…").foregroundStyle(Theme.onAccent)
                    }
                    .buttonStyle(.glassProminent)
                    .accessibilityIdentifier("goal-check-saved")
                }
                switch now.status {
                case .working:
                    // quiet: the goal is going well, and pausing is there
                    // to be found, not to be urged. resuming is the next
                    // step when it stopped, and takes the accent.
                    Button { act(.pauseGoal) } label: { wide("Pause Goal") }
                        .buttonStyle(.glass)
                case .paused, .blocked:
                    Button { act(.resumeGoal) } label: {
                        wide("Resume Goal").foregroundStyle(Theme.onAccent)
                    }
                    .buttonStyle(.glassProminent)
                case .spent:
                    VStack(spacing: Space.close) {
                        extendAction
                        Button { act(.clearGoal) } label: { wide("Dismiss Goal") }
                            .buttonStyle(.glass)
                    }
                case .done:
                    Button { act(.clearGoal) } label: { wide("Dismiss Goal") }
                        .buttonStyle(.glass)
                }
            }
            .readingSheetColumn()
            .padding(.bottom, Space.close)
            .background(Theme.background)
        }
    }

    /// Add Turns when the owner's snapshot allows it.
    @ViewBuilder
    private var extendAction: some View {
        switch adding.phase {
        case .offer:
            Button { confirming = true } label: {
                wide("Add Turns…").foregroundStyle(Theme.onAccent)
            }
            .buttonStyle(.glassProminent)
            .accessibilityIdentifier("goal-add-turns")
        default:
            EmptyView()
        }
    }

    /// Why more turns are not offered, or what the last try did.
    @ViewBuilder
    private var extensionNote: some View {
        switch adding.phase {
        case .upgrade where now.status == .spent:
            note("Adding turns needs a newer ev on this machine.")
        case let .unavailable(reason) where now.status == .spent:
            note(GoalExtension.words(reason))
        case .changed where now.status == .spent:
            note("This Goal changed on the machine. Wait for the session to catch up, then look again.")
        case let .raised(limit):
            note("Turn limit raised to \(limit). The Goal continues.")
        case .uncertain:
            note(adding.notice ?? GoalExtension.unconfirmed)
        case .offer where adding.notice != nil:
            note(adding.notice ?? "")
        default:
            EmptyView()
        }
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(.callout)
            .foregroundStyle(Theme.inkDim)
            .accessibilityIdentifier("goal-extend-note")
    }

    private func wide(_ title: String) -> some View {
        Text(title)
            .font(.body.weight(.semibold))
            .frame(maxWidth: .infinity)
            .padding(.vertical, Space.tight)
    }

    private func act(_ command: Command) {
        Task { await model.goal(command) }
        dismiss()
    }

    nonisolated static func word(_ status: Goal.Status) -> String {
        switch status {
        case .working: "Working"
        case .done: "Done"
        case .paused: "Paused"
        case .blocked: "Blocked"
        case .spent: "Out of budget"
        }
    }
}

/// Goal Details as the page shows it. The page owns it, not the Goal
/// bar: the bar hides while the feed catches up after a reconnect, and
/// a sheet hung off it closed mid-read.
struct GoalDetails: Equatable {
    struct Shown: Identifiable, Equatable {
        let id: UUID
        /// The goal it was opened for, shown while the feed has none.
        let goal: Goal
    }

    private(set) var shown: Shown?

    mutating func open(_ goal: Goal) {
        shown = Shown(id: UUID(), goal: goal)
    }

    mutating func close() {
        shown = nil
    }

    /// Closes once a caught-up feed has no goal: it was cleared. A feed
    /// still catching up says nothing about the goal yet.
    mutating func settle(caughtUp: Bool, goal: Goal?) {
        if caughtUp, goal == nil {
            shown = nil
        }
    }
}

/// Presents Goal Details for the page, and hands the bar a way to open it.
struct GoalDetailsSheet: ViewModifier {
    let model: SessionModel
    @State private var details = GoalDetails()

    func body(content: Content) -> some View {
        content
            .environment(\.openGoal) { details.open($0) }
            .sheet(item: shown) { GoalSheet(goal: $0.goal, model: model) }
            .onChange(of: model.caughtUp && model.state.goal == nil) {
                details.settle(caughtUp: model.caughtUp, goal: model.state.goal)
            }
    }

    private var shown: Binding<GoalDetails.Shown?> {
        Binding {
            details.shown
        } set: { now in
            if now == nil {
                details.close()
            }
        }
    }
}

extension EnvironmentValues {
    /// Opens Goal Details for the page; nil where there is none.
    @Entry var openGoal: (@MainActor (Goal) -> Void)?
}
