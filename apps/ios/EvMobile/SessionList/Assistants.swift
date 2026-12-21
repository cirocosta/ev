import EvKit
import SwiftUI

extension SessionsModel {
    /// A machine's assistant, as the lists show it.
    struct Assistant: Identifiable {
        let server: URL
        /// The machine's name.
        let machine: String
        /// Its open session; nil until it is first used.
        let session: SessionInfo?

        var id: URL {
            server
        }
    }

    /// The assistants the list of `scope` shows, in the machines' order:
    /// one for each server that keeps one.
    func assistants(in scope: Scope) -> [Assistant] {
        machines.indices.compactMap { i in
            let machine = machines[i]
            guard machine.info?.hasAssistant == true else { return nil }
            switch scope {
            case .all: break
            case .project: return nil
            case let .machine(url): guard url == machine.id else { return nil }
            }
            return Assistant(server: machine.id, machine: label(i), session: assistantSessions[machine.id])
        }
    }
}

/// The rows of the assistants, above the sessions of a list.
struct Assistants: View {
    let model: SessionsModel
    let scope: Scope

    var body: some View {
        let rows = model.assistants(in: scope)
        if !rows.isEmpty {
            Section {
                ForEach(rows) { assistant in
                    NavigationLink(value: Route.assistant(assistant.server)) {
                        // a machine's own list need not repeat its name, nor
                        // the only machine's.
                        AssistantRow(
                            assistant: assistant,
                            showsMachine: scope == .all && model.machines.count > 1
                        )
                        .accessibilityIdentifier("assistant-\(assistant.machine)")
                    }
                    .navigationLinkIndicatorVisibility(.hidden)
                    .listRowBackground(Color.clear)
                    .summaryRowInsets()
                    .listRowSeparator(.hidden, edges: .top)
                    .listRowSeparatorTint(Theme.border, edges: .bottom)
                    // archived with others it cannot be.
                    .selectionDisabled()
                }
            }
            .listSectionSeparator(.hidden)
        }
    }
}

struct AssistantRow: View {
    let assistant: SessionsModel.Assistant
    var showsMachine = false
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let session = assistant.session
        let stacked = typeSize.isAccessibilitySize
        let line = stacked
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: Space.close))
        HStack(alignment: .firstTextBaseline, spacing: Space.block) {
            AssistantMark()
            VStack(alignment: .leading, spacing: Space.tight) {
                line {
                    Text(session?.displayTitle ?? "Assistant")
                        .font(.headline)
                        .foregroundStyle(Theme.ink)
                        .lineLimit(1)
                    if showsMachine {
                        // which one it is: told apart by its machine.
                        Text(assistant.machine)
                            .font(.subheadline)
                            .foregroundStyle(Theme.inkDim)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    if !stacked {
                        Spacer(minLength: 0)
                    }
                    if let session, session.glyph != "idle" {
                        StatusGlyph(status: session.glyph)
                    }
                    if let date = session?.updatedDate {
                        Text(SessionRow.when(date))
                            .font(.footnote)
                            .foregroundStyle(Theme.inkDim)
                            .monospacedDigit()
                            .layoutPriority(1)
                    }
                }
                Text(preview)
                    .font(.subheadline)
                    .foregroundStyle(session?.setback == nil ? Theme.inkDim : Theme.failed)
                    // one height at work and at rest, so the sessions below stay.
                    .lineLimit(stacked ? 2 : 1, reservesSpace: true)
            }
        }
    }

    private var preview: String {
        guard let session = assistant.session else { return "One conversation that stays open" }
        if let detail = session.detail {
            return detail
        }
        if session.isAtWork {
            return "Working"
        }
        return session.said.map { String(inlineMarkdown($0).characters) } ?? "Ready"
    }
}

/// The assistant's mark, as the desktop app draws it: a face of two eyes.
struct AssistantMark: View {
    @ScaledMetric(relativeTo: .headline) private var side = 18.0

    var body: some View {
        Circle()
            .strokeBorder(Theme.ink, lineWidth: side / 12)
            .overlay {
                HStack(spacing: side / 6) {
                    Circle().frame(width: side / 7, height: side / 7)
                    Circle().frame(width: side / 7, height: side / 7)
                }
                .foregroundStyle(Theme.ink)
            }
            .frame(width: side, height: side)
            // centred on the title's capitals, not standing on its line.
            .alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + side * 0.32 }
            .accessibilityHidden(true)
    }
}

/// Opens a machine's assistant: asks the server which session it goes on
/// in, since a long conversation moves to a new one, then shows that.
struct AssistantPage<Page: View>: View {
    let client: EvClient
    /// The session the lists have for it, shown when the server does not
    /// answer: its page says how the connection fares.
    let known: SessionInfo?
    @ViewBuilder let page: (SessionInfo) -> Page
    @State private var session: SessionInfo?
    @State private var failure: ErrorText?
    @State private var attempt = 0

    var body: some View {
        Group {
            if let session {
                page(session).id(session.id)
            } else if let failure {
                ContentUnavailableView {
                    Label("Can’t open the assistant", systemImage: "wifi.exclamationmark")
                } description: {
                    Text(failure.summary).foregroundStyle(Theme.inkDim).errorDetail(failure)
                } actions: {
                    Button("Try Again") {
                        self.failure = nil
                        attempt += 1
                    }
                }
            } else {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .background { Theme.background.ignoresSafeArea() }
        .navigationTitle("Assistant")
        .navigationBarTitleDisplayMode(.inline)
        .task(id: attempt) {
            // once: a page come back to stays on its session, with its draft.
            guard session == nil else { return }
            do {
                session = try await client.assistant()
            } catch {
                guard !Task.isCancelled else { return }
                session = known
                failure = ErrorText(error)
            }
        }
    }
}
