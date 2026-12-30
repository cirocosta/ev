import AssistantKit
import EvKit
import SwiftUI

struct ThreadView: View {
    let book: Notebook
    let page: Page
    let workspace: Workspace
    let navigation: SidebarNavigation

    var body: some View {
        VStack(spacing: 0) {
            if let failure = page.failure {
                Banner(message: failure) { book.reload() }
            } else if page.reconnecting {
                Label("Reconnecting…", systemImage: "arrow.clockwise").font(.callout).padding(6)
            }
            if let view = page.view {
                ConversationView(
                    view: view,
                    book: book,
                    page: page,
                    workspace: workspace,
                    navigation: navigation,
                    following: navigation.readings[view]?.anchor == nil,
                )
            } else if page.failure == nil {
                ProgressView("Reading messages…").frame(maxHeight: .infinity)
            } else {
                Spacer()
            }
        }
    }
}

enum ConversationField: Hashable {
    case message
    case answer(Int)

    /// A slow replay can arrive after the person starts searching. Only
    /// an explicit switch can take focus from the table, never from typing.
    @MainActor static func acceptsFocus(
        from responder: NSResponder?, current: Self?, explicit: Bool,
    ) -> Bool {
        if let editor = responder as? NSTextView {
            return current != nil && !editor.hasMarkedText()
        }
        if let table = responder as? NSTableView, table.enclosingScrollView is AssistantScroll {
            return explicit
        }
        return true
    }
}

/// Keep word-by-word caption updates out of the composer and the question form.
private struct Feed: View {
    @Environment(VoiceController.self) private var voice
    let view: Conversation
    let book: Notebook
    let page: Page
    let workspace: Workspace
    let readings: ReadingPositions
    @Binding var selection: CardSheet.Selection?
    @Binding var following: Bool

    private enum SessionState { case empty, running, idle }

    private var sessionState: SessionState? {
        guard view.target.conversation.isSession, !view.closed else { return nil }
        if view.rows.isEmpty {
            return .empty
        }
        return view.turn == nil ? .idle : .running
    }

    var body: some View {
        Timeline(
            view: view, book: book, page: page, selection: $selection, following: $following,
            captions: voice.captions(for: view, page: page.id), workspace: workspace, readings: readings,
        )
        .onChange(of: view.cursor) { voice.published(view, page: page.id) }
        .onChange(of: sessionState) {
            // The first input names a session. Refresh that title and the
            // running indicator at turn boundaries, never on each token.
            guard sessionState == .running || sessionState == .idle else { return }
            Task { await book.refresh(afterWrite: true) }
        }
    }
}

private struct ConversationView: View {
    let view: Conversation
    let book: Notebook
    let page: Page
    let workspace: Workspace
    let navigation: SidebarNavigation
    @State var following: Bool
    @State private var selection: CardSheet.Selection?
    @FocusState private var focus: ConversationField?

    private func canFocus(explicit: Bool) -> Bool {
        !workspace.browsing && ConversationField.acceptsFocus(
            from: (NSApp.keyWindow ?? NSApp.mainWindow)?.firstResponder, current: focus, explicit: explicit,
        )
    }

    var body: some View {
        let compose = navigation.composeOnPage == page.id && navigation.sheet == nil
        Feed(
            view: view,
            book: book,
            page: page,
            workspace: workspace,
            readings: navigation.readings,
            selection: $selection,
            following: $following,
        )
        .sheet(item: $selection) { item in
            CardSheet(card: item.card, page: page, book: book)
        }
        .overlay(alignment: .bottom) {
            if let browser = workspace.browser, browser.mode == .peek, let document = browser.document {
                GeometryReader { bounds in
                    QuickLookCard(browser: browser, document: document)
                        .frame(maxWidth: 725)
                        .frame(height: min(500, bounds.size.height * 0.68))
                        .padding(.horizontal, 18).padding(.bottom, 6)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
                }
            } else if !following {
                Button("Latest", systemImage: "arrow.down") {
                    following = true
                }
                .buttonStyle(.glass).clipShape(.capsule).padding(.bottom, 12)
            }
        }
        .safeAreaBar(edge: .bottom) {
            VStack(spacing: 8) {
                CaptionWarning(page: page.id)
                if let number = book.newer?.number {
                    Button("Go to Chapter \(number)", systemImage: "arrow.down") { book.showLatest() }
                        .buttonStyle(.glass)
                } else if book.selection.isSession, view.closed || book.item?.archived == true {
                    Label("Archived session", systemImage: "archivebox").foregroundStyle(.secondary)
                } else if view.closed {
                    Button("Continue in a New Chapter") { Task { await navigation.start(in: book) } }
                        .buttonStyle(.glassProminent).disabled(book.opening || book.unavailable)
                }
                if let response = page.draft.answer, response.matches(view), book.newer == nil {
                    QuestionForm(view: view, response: response, page: page, book: book, focus: $focus)
                        .id(response.id)
                        .disabled(!book.writable)
                } else if !view.cards.isEmpty, !view.closed, book.newer == nil, book.item?.archived == false {
                    // Keep the transcript's bottom inset stable during a switch or reconnect.
                    pendingQuestions.disabled(!book.writable)
                }
                if !view.closed && book.newer == nil && book.item?.archived != true || page.draft.hasContent || page
                    .draft.pending != nil
                {
                    Composer(
                        book: book,
                        page: page,
                        view: view,
                        draft: page.draft,
                        focus: $focus,
                        workspace: workspace,
                    )
                }
            }
            .frame(maxWidth: 750)
            .padding(.horizontal, 18).padding(.bottom, 17).padding(.top, 5)
            .frame(maxWidth: .infinity)
            .onChange(of: compose, initial: true) {
                guard compose else { return }
                navigation.composeOnPage = nil
                guard !view.closed, book.newer == nil, canFocus(explicit: true) else { return }
                focus = view.question == nil ? .message : .answer(0)
            }
            .onChange(of: workspace.browsing) { _, browsing in
                if browsing {
                    focus = nil
                } else if view.question == nil {
                    focus = .message
                }
            }
            .onChange(of: workspace.browser?.mode) { _, mode in
                if mode == .peek, view.question == nil {
                    focus = .message
                }
            }
            .onChange(of: workspace.browser?.askRevision) { _, revision in
                if let revision, revision > 0, view.question == nil {
                    focus = .message
                }
            }
            .onChange(of: view.question?.id, initial: true) { previous, question in
                guard canFocus(explicit: false) else { return }
                if question == nil {
                    // a second Return must not submit a draft left behind the form.
                    if focus != .message {
                        focus = previous != nil && page.draft.hasContent ? nil : .message
                    }
                } else if focus != .message || page.draft.text.isEmpty {
                    focus = .answer(0)
                }
            }
        }
    }

    private struct CaptionWarning: View {
        let page: UUID
        @Environment(VoiceController.self) private var voice

        var body: some View {
            if voice.owner == page, let warning = voice.tail.warning {
                HStack {
                    Label(warning.rawValue, systemImage: "exclamationmark.circle")
                    Spacer(minLength: 0)
                    Button("Dismiss", systemImage: "xmark", action: voice.dismissCaptionWarning)
                        .labelStyle(.iconOnly).buttonStyle(.borderless)
                }
                .font(.callout).foregroundStyle(.secondary)
                .padding(.horizontal, 12)
            }
        }
    }

    @ViewBuilder private var pendingQuestions: some View {
        if view.cards.count == 1, let card = view.cards.first {
            Button {
                selection = CardSheet.Selection(card: card)
            } label: {
                Label(card.post.questions.first?.question ?? "Review Question", systemImage: "questionmark.bubble")
                    .lineLimit(1)
            }.buttonStyle(.glass)
        } else {
            Menu("\(view.cards.count) Questions", systemImage: "questionmark.bubble") {
                ForEach(view.cards, id: \.post.id) { card in
                    Button(card.post.questions.first?.question ?? "Review Question") {
                        selection = CardSheet.Selection(card: card)
                    }
                }
            }.fixedSize()
        }
    }
}

struct Stamp: View {
    let date: Date

    var body: some View {
        let day = Calendar.current.isDateInToday(date) ? "Today" : date.formatted(.dateTime.month(.abbreviated).day())
        Text("\(day) \(date.formatted(date: .omitted, time: .shortened))")
            .font(.system(size: 12, weight: .medium)).foregroundStyle(.secondary)
            .padding(.top, 13).padding(.bottom, 3)
    }
}

struct Greeting: View {
    let book: Notebook
    let draft: Draft

    var body: some View {
        if book.item?.archived == true || book.page?.view?.closed == true || book.newer != nil {
            Text("No messages").foregroundStyle(.secondary).padding(.vertical, 70)
        } else {
            welcome
        }
    }

    private var welcome: some View {
        VStack(spacing: 12) {
            Mark(size: 56)
            Text("What can I help with?")
                .font(.system(size: 26, weight: .medium, design: .serif))
            Text("Message \(book.recipient) below or start with an example.")
                .foregroundStyle(.secondary)
            HStack {
                suggestion("Plan my day", "Help me plan my day. Start by asking about my priorities.")
                suggestion("Review a change", "Review my latest change. Tell me which tests to run.")
            }
            .padding(.top, 6)
        }
        .padding(.vertical, 70)
    }

    private func suggestion(_ title: String, _ text: String) -> some View {
        Button(title) { draft.text = text }
            .buttonStyle(.glass).disabled(!book.writable || draft.hasContent || draft.pending != nil)
    }
}
