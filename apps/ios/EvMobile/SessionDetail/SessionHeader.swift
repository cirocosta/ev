import EvKit
import SwiftUI

/// The session's bar. Its title and subtitle are one control: the
/// session's name, and under it where it runs and on what model, or how
/// its connection fares. A tap opens the session's details, where a title
/// the bar cuts short is read whole. Beside it, the session's menu. a
/// modifier, so a status frame re-runs this body alone and not the
/// session view's.
struct SessionHeader: ViewModifier {
    let model: SessionModel
    let schedules: AssistantSchedules
    /// The machines, to name an assistant's; none in a fixture.
    @Environment(SessionsModel.self) private var sessions: SessionsModel?
    @State private var showing = false
    @State private var renaming = false
    @State private var showingSchedules = false

    func body(content: Content) -> some View {
        content
            // the accessory buttons can fill the navigation bar; give the
            // title and model a full-width row that does not compete with them.
            .safeAreaInset(edge: .top, spacing: 0) {
                title
                    .padding(.horizontal, Space.card)
                    .padding(.vertical, Space.tight)
                    .background(Theme.background)
            }
            .toolbar {
                // stands where the bar would repeat the title. removing the
                // title is not enough: a page that showed one while it
                // loaded, as the assistant's does, keeps it.
                ToolbarItem(placement: .principal) {
                    Color.clear.frame(width: 1, height: 1).accessibilityHidden(true)
                }
                ToolbarItem(placement: .topBarTrailing) {
                    SessionMenu(
                        model: model,
                        openSchedules: model.info?.assistant != nil && schedules.canOpen
                            ? { showingSchedules = true } : nil,
                        rename: { renaming = true }
                    )
                }
            }
            // a sheet, not a pushed page: the session's page stays where
            // it is beneath it, so its stream, a turn at work, a live
            // voice room, the draft and the feed's place are untouched.
            .sheet(isPresented: $showing) { SessionSheet(model: model) }
            // on the page, not in the menu, which is gone once tapped.
            .sheet(isPresented: $renaming) { RenameSheet(model: model) }
            .sheet(isPresented: $showingSchedules) { SchedulesSheet(model: schedules) }
            .background(alignment: .top) {
                // the session's state for UI tests and VoiceOver: what it
                // does now and how many turns ended, which lazy feed rows
                // cannot tell. the bar draws the subtitle, so this is clear.
                Color.clear
                    .frame(width: 1, height: 1)
                    .accessibilityElement()
                    .accessibilityLabel("Session state")
                    .accessibilityIdentifier("session-state")
                    .accessibilityValue("\(state) \(model.state.endedTurns)")
            }
    }

    private var title: some View {
        Button {
            showing = true
        } label: {
            VStack(spacing: 0) {
                HStack(spacing: Space.tight) {
                    Text(model.title)
                        .font(.headline)
                        .lineLimit(1)
                    // quiet: there is more behind the title.
                    Image(systemName: "chevron.right")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(Theme.faint)
                }
                if !subtitle.isEmpty {
                    Text(subtitle)
                        .font(.meta)
                        .foregroundStyle(Theme.inkDim)
                        .lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        // a bar does not grow with the text: past this the details page,
        // which does, is where the title is read.
        .dynamicTypeSize(...DynamicTypeSize.xxLarge)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([model.title, subtitle].filter { !$0.isEmpty }.joined(separator: ", "))
        .accessibilityHint("Shows the session's details")
        .accessibilityAddTraits(.isHeader)
        .accessibilityIdentifier("session-header")
    }

    private var subtitle: String {
        switch model.connection {
        case .live: detail
        case .connecting: "Connecting"
        case .reconnecting: "Reconnecting"
        case let .failed(message): message.summary
        }
    }

    private var state: String {
        let t = model.state
        if t.pendingApproval != nil {
            return "approval"
        }
        if t.pendingQuestion != nil {
            return "question"
        }
        return t.isRunning ? "running" : "idle"
    }

    private var detail: String {
        guard let info = model.info else { return "" }
        // each machine has an assistant: which one this is.
        let machine = info.assistant.flatMap { _ in sessions?.name(of: model.client.endpoint.baseURL) }
        return [machine ?? info.place, info.model].filter { !$0.isEmpty }.joined(separator: " · ")
    }
}
