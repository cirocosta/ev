import EvKit
import SwiftUI
import UIKit

extension SessionsModel {
    /// A machine's assistant, as the lists show it.
    struct Assistant: Identifiable {
        let server: URL
        /// The machine's name.
        let machine: String
        /// Its open session; nil until it is first used.
        let session: SessionInfo?
        let offline: Bool

        var preview: String {
            if offline {
                return "Unreachable"
            }
            guard let session else { return "One conversation that never ends" }
            if let detail = session.detail {
                return detail
            }
            if session.isAtWork {
                return "Working"
            }
            return session.said.map { String(inlineMarkdown($0).characters) } ?? "Ready"
        }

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
            case .label, .unlabeled: return nil
            case let .machine(url): guard url == machine.id else { return nil }
            }
            return Assistant(
                server: machine.id, machine: label(i), session: assistantSessions[machine.id],
                offline: machine.error != nil
            )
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
                        // one with a name of its own is still said to be one.
                        .accessibilityLabel(spokenTitle)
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
                    if !assistant.offline, let session, session.glyph != "idle" {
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
                Text(assistant.preview)
                    .font(.subheadline)
                    .foregroundStyle(assistant.offline || session?.setback == nil ? Theme.inkDim : Theme.failed)
                    // one height at work and at rest, so the sessions below stay.
                    .lineLimit(stacked ? 2 : 1, reservesSpace: true)
            }
        }
    }

    private var spokenTitle: String {
        let title = assistant.session?.displayTitle ?? "Assistant"
        return title == "Assistant" ? title : "\(title), assistant"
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
/// in, since a long conversation moves to a new one, then shows that. The
/// open page asks again when its session closes, which is how a chapter ends:
/// it moves on with what is typed, or offers to.
struct AssistantPage<Page: View>: View {
    let client: EvClient
    /// The session the lists have for it, shown while lookup runs.
    let known: SessionInfo?
    /// An explicit visit, distinct from asking for the current assistant.
    let visiting: ChapterVisit?
    let visit: @MainActor (ChapterVisit) -> Void
    @ViewBuilder let page: (String, SessionInfo?, _ draft: String) -> Page
    @State private var session: SessionInfo?
    @State private var openingSuccessor: SessionInfo?
    @State private var checked = false
    @State private var failure: ErrorText?
    @State private var attempt = 0

    private var opened: SessionInfo? {
        visiting?.initial(on: client.endpoint)
    }

    var body: some View {
        Group {
            if let session = session ?? opened ?? (visiting == nil ? known : nil) {
                ChapterPage(
                    client: client, id: session.id, initial: session,
                    checkingOpening: !checked && opened == nil && visiting == nil,
                    openingSuccessor: openingSuccessor, visit: visit, page: page
                )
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
            // pin the first page before awaiting the server: a catalogue
            // update during lookup must not replace its composer.
            guard !checked, opened == nil else { return }
            if visiting == nil, session == nil {
                session = known
            }
            do {
                let answer = if let visiting {
                    try await visiting.resolve(on: client)
                } else {
                    try await client.assistant()
                }
                try Task.checkCancellation()
                checked = true
                if let session {
                    if answer.id != session.id {
                        openingSuccessor = answer
                    }
                } else {
                    session = answer
                }
            } catch {
                guard !Task.isCancelled else { return }
                checked = session != nil
                failure = ErrorText(error)
            }
        }
    }
}

/// Keep the requested session on screen while its metadata loads. Once
/// it proves to be a closed assistant chapter, it can continue in place
/// with its draft, or open the successor over protected work.
struct ChapterPage<Page: View>: View {
    let client: EvClient
    let id: String
    let initial: SessionInfo?
    var checkingOpening = false
    var openingSuccessor: SessionInfo?
    let visit: @MainActor (ChapterVisit) -> Void
    @ViewBuilder let page: (String, SessionInfo?, _ draft: String) -> Page
    @State private var successor: SessionInfo?
    @State private var draft = ""

    var body: some View {
        let shown = successor?.id ?? id
        page(shown, successor ?? initial, draft).id(shown)
            .environment(\.nextChapter, NextChapter(
                ask: client.assistant,
                go: { next, typed in
                    draft = typed
                    successor = next
                },
                visit: { next in
                    visit(ChapterVisit(
                        from: SessionRef(server: client.endpoint.baseURL, id: shown),
                        next: next, pairing: client.endpoint.pairing
                    ))
                },
                checkingOpening: successor == nil && checkingOpening,
                openingSuccessor: successor == nil ? openingSuccessor : nil
            ))
    }
}

/// How a closed assistant chapter goes on in the next one.
struct NextChapter {
    /// The server's word on which session the conversation is in.
    let ask: @MainActor () async throws -> SessionInfo
    /// Shows that session, with the text typed so far.
    let go: @MainActor (SessionInfo, _ draft: String) -> Void
    /// Opens it over the old chapter without replacing it.
    let visit: @MainActor (SessionInfo) -> Void
    /// Opening has its own lookup and must decide whether to keep the draft.
    var checkingOpening = false
    var openingSuccessor: SessionInfo?
}

struct ChapterVisit: Hashable {
    let from: SessionRef
    /// The exact successor the server already returned. The catalogue can
    /// be behind it while a session is open.
    let next: SessionInfo
    /// Like a session's other saved inputs, this snapshot belongs to one pairing.
    let pairing: String

    var to: SessionRef {
        SessionRef(server: from.server, id: next.id)
    }

    private func matches(_ endpoint: Endpoint) -> Bool {
        from.server == endpoint.baseURL && pairing == endpoint.pairing
    }

    func initial(on endpoint: Endpoint) -> SessionInfo? {
        matches(endpoint) ? next : nil
    }

    /// Only the original pairing can still have the covered page underneath.
    func covered(on endpoint: Endpoint) -> SessionRef? {
        matches(endpoint) ? from : nil
    }

    func resolve(on client: EvClient) async throws -> SessionInfo {
        guard client.endpoint.baseURL == from.server else {
            throw EvError(status: 502, code: "invalid_result", message: "The chapter belongs to another machine")
        }
        if let known = initial(on: client.endpoint) {
            return known
        }
        // A new pairing must resolve the named chapter, not its current assistant.
        let session = try await client.session(to.id)
        guard session.assistant != nil else {
            throw EvError(status: 502, code: "invalid_result", message: "The server answered with another session")
        }
        return session
    }
}

extension EnvironmentValues {
    @Entry var nextChapter: NextChapter?
    @Entry var coveredChapter: SessionRef?
}

/// Asks for the next chapter once this one is closed, as another device's
/// request can do. It goes there with what is typed, when nothing else on the
/// page belongs to this session alone. The next chapter starts empty, so a
/// page that is only read stays, and `ChapterBar` offers the way on.
struct FollowsChapters: ViewModifier {
    let model: SessionModel
    @Binding var draft: String
    /// Nothing but text is in the composer, and nothing is open over it.
    let free: Bool
    @Binding var next: SessionInfo?
    @Environment(\.nextChapter) private var chapters
    @Environment(\.scenePhase) private var scene

    private var closedAssistant: Bool {
        model.info?.assistant != nil && model.info?.status == "closed"
    }

    private struct Ask: Equatable {
        let needsSuccessor: Bool
        let front: Bool
    }

    // The composer carries its mode separately from the text.
    let intent: Composer.DraftIntent
    var keepsChapter = false

    var ready: Bool {
        // An empty feed before the replay boundary does not mean the chapter is empty.
        next != nil && !keepsChapter && free && intent.isPlainText && model.canAdvanceAssistantChapter
            && model.caughtUp && (!draft.isEmpty || model.lines.isEmpty)
    }

    func body(content: Content) -> some View {
        let ask = Ask(
            needsSuccessor: closedAssistant && chapters?.checkingOpening != true && chapters?.openingSuccessor == nil,
            front: scene == .active
        )
        content
            .task(id: ask) {
                guard ask.needsSuccessor, ask.front, let chapters else { return }
                var wait = 1
                while !Task.isCancelled {
                    if let answer = try? await chapters.ask() {
                        next = answer.id == model.id ? nil : answer
                        return
                    }
                    try? await Task.sleep(for: .seconds(wait))
                    wait = min(wait * 2, 60)
                }
            }
            // decided here and not where the answer lands: that task holds the
            // composer as it was when it asked.
            .onChange(of: ready, initial: true) { _, goes in
                guard goes, let next else { return }
                chapters?.go(next, draft)
            }
    }
}

/// The composer, or on a chapter that ended, where nothing more can be said,
/// the way to the one the conversation is in. Something typed keeps the
/// composer: it goes along by itself.
struct ChapterBar<Bar: View>: View {
    let model: SessionModel
    @Binding var draft: String
    /// Nothing but text is in the composer.
    let free: Bool
    let next: SessionInfo?
    @Binding var keepsChapter: Bool
    @ViewBuilder let bar: (Bool) -> Bar
    @Environment(\.nextChapter) private var chapters

    private var chapterEnded: Bool {
        model.info?.status == "closed" && model.info?.assistant != nil
    }

    var showsComposer: Bool {
        !(free && draft.isEmpty && chapterEnded)
    }

    var showsContinuation: Bool {
        !showsComposer && model.canAdvanceAssistantChapter
    }

    private var canContinue: Bool {
        chapterEnded && free && model.canAdvanceAssistantChapter
            && (draft.isEmpty || keepsChapter)
    }

    /// Something here cannot go along: an unsettled message, a photo, a Plan
    /// or Goal. The next chapter then opens over this one, which keeps it.
    var showsVisit: Bool {
        chapterEnded && (!free || !model.outgoing.isEmpty)
    }

    /// Text alone goes along by itself, with nothing to explain.
    private var explains: Bool {
        !showsComposer || showsVisit || canContinue
    }

    var body: some View {
        VStack(spacing: Space.close) {
            if explains {
                Text("This conversation has moved on.")
                    .font(.subheadline)
                    .foregroundStyle(Theme.inkDim)
                    .padding(.top, showsContinuation ? 0 : Space.close)
            }
            if !showsContinuation {
                // A change in the successor or outbox must not replace the
                // composer while it's holding focus or reconciling Plan.
                bar(showsComposer)
            }
            if let next, let chapters {
                if showsVisit {
                    Button("View newer messages") {
                        // Resign before pushing, while this field is still
                        // on screen; UIKit can otherwise restore its keyboard
                        // over the old page on Back.
                        UIApplication.shared.sendAction(
                            #selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil
                        )
                        keepsChapter = true
                        chapters.visit(next)
                    }
                    .buttonStyle(.glass)
                    .controlSize(.large)
                    .accessibilityHint("Back returns to what is here")
                } else if canContinue {
                    continueButton(next, chapters: chapters)
                }
            }
        }
        .frame(maxWidth: showsContinuation ? .infinity : nil)
        .padding(.vertical, showsContinuation ? Space.block : 0)
    }

    private func continueButton(_ next: SessionInfo, chapters: NextChapter) -> some View {
        Button("Continue conversation") {
            guard canContinue else { return }
            chapters.go(next, draft)
        }
        .buttonStyle(.glass)
        .controlSize(.large)
    }
}

private extension SessionModel {
    /// The current chapter keeps its outbox and any active work.
    var canAdvanceAssistantChapter: Bool {
        outgoing.isEmpty && !state.isRunning
    }
}

/// The way back to the chapter before, above an assistant's first message.
struct EarlierChapter: View {
    let model: SessionModel
    /// Something typed or unsent is on this page, which leaving it would lose.
    let keepsPage: Bool
    @Environment(\.openSession) private var openSession
    @Environment(\.sessionServer) private var server
    @Environment(\.coveredChapter) private var coveredChapter
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        if let previous = model.info?.assistant?.previous, let server, let openSession {
            let ref = SessionRef(server: server, id: previous)
            Button {
                if ref == coveredChapter, !keepsPage {
                    dismiss()
                } else {
                    openSession(ref)
                }
            } label: {
                Label("Show earlier messages", systemImage: "clock.arrow.circlepath")
                    .font(.subheadline)
                    .foregroundStyle(Theme.inkDim)
                    .frame(maxWidth: .infinity, minHeight: 44)
                    .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .accessibilityHint("Opens where this conversation was before")
        }
    }
}
