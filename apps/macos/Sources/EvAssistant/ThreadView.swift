import AssistantKit
import EvKit
import SwiftUI

struct ThreadView: View {
    let book: Notebook
    let page: Page
    let workspace: Workspace

    var body: some View {
        VStack(spacing: 0) {
            if let failure = page.failure {
                Banner(message: failure) { book.reload() }
            } else if page.reconnecting {
                Label("Reconnecting…", systemImage: "arrow.clockwise").font(.callout).padding(6)
            }
            if let view = page.view {
                ConversationView(view: view, book: book, page: page, workspace: workspace)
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
}

/// Keep word-by-word caption updates out of the composer and the question form.
private struct Feed: View {
    @Environment(VoiceController.self) private var voice
    let view: Conversation
    let book: Notebook
    let page: Page
    let workspace: Workspace
    @Binding var selection: CardSheet.Selection?
    @Binding var following: Bool

    var body: some View {
        Timeline(
            view: view, book: book, page: page, selection: $selection, following: $following,
            captions: voice.captions(for: view, page: page.id), workspace: workspace,
        )
        .onChange(of: view.cursor) { voice.published(view, page: page.id) }
    }
}

private struct ConversationView: View {
    let view: Conversation
    let book: Notebook
    let page: Page
    let workspace: Workspace
    @State private var following = true
    @State private var selection: CardSheet.Selection?
    @FocusState private var focus: ConversationField?

    var body: some View {
        Feed(view: view, book: book, page: page, workspace: workspace, selection: $selection, following: $following)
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
                    if let newer = book.newer {
                        Button("Go to Chapter \(newer.number)", systemImage: "arrow.down") { book.showLatest() }
                            .buttonStyle(.glass)
                    } else if view.closed {
                        Button("Continue in a New Chapter") { Task { await book.open() } }
                            .buttonStyle(.glassProminent).disabled(book.opening || book.unavailable)
                    }
                    if let question = view.question, !view.closed, book.newer == nil {
                        QuestionForm(view: view, question: question, page: page, book: book, focus: $focus)
                            .id(question.id)
                            .disabled(!book.writable)
                    } else if !view.cards.isEmpty, book.writable {
                        pendingQuestions
                    }
                    if !view.closed && book.newer == nil || page.draft.hasContent || page.draft.pending != nil {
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
                    guard !workspace.browsing else { return }
                    let responder = (NSApp.keyWindow ?? NSApp.mainWindow)?.firstResponder
                    // Loading a chapter must not interrupt arrow keys or type selection.
                    if let table = responder as? NSTableView, table.enclosingScrollView is AssistantScroll {
                        return
                    }
                    let editor = responder as? NSTextView
                    // leave search fields and text composition alone.
                    if focus == nil && editor != nil || editor?.hasMarkedText() == true {
                        return
                    }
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
        VStack(spacing: 12) {
            Mark(size: 56)
            Text("What can I help with?")
                .font(.system(size: 26, weight: .medium, design: .serif))
            Text("Message \(book.title) below or start with an example.")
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
            .buttonStyle(.glass).disabled(draft.hasContent || draft.pending != nil)
    }
}
