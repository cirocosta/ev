import AssistantKit
import EvKit
import SwiftUI

struct ThreadView: View {
    let book: Notebook
    let page: Page

    var body: some View {
        VStack(spacing: 0) {
            if let failure = page.failure {
                Banner(message: failure) { book.reload() }
            } else if page.reconnecting {
                Label("Reconnecting…", systemImage: "arrow.clockwise").font(.callout).padding(6)
            }
            if let view = page.view {
                ConversationView(view: view, book: book, page: page)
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

private struct ConversationView: View {
    private struct Layout: Equatable {
        let content: CGSize
        let viewport: CGSize
        let nearBottom: Bool

        init(_ geometry: ScrollGeometry) {
            content = geometry.contentSize
            viewport = geometry.containerSize
            nearBottom = content.height + geometry.contentInsets.bottom - geometry.visibleRect.maxY < 42
        }
    }

    let view: Conversation
    let book: Notebook
    let page: Page
    @State private var position = ScrollPosition(edge: .bottom)
    @State private var nearBottom = true
    @State private var following = true
    @State private var scrolling = false
    @State private var selection: CardSheet.Selection?
    @FocusState private var focus: ConversationField?

    var body: some View {
        ScrollView {
            LazyVStack(spacing: 10) {
                if page.chapter.previous != nil {
                    Button("Show Earlier Messages") { Task { await book.previous() } }
                        .buttonStyle(.link)
                        .disabled(book.opening).padding(.vertical, 6)
                }
                if view.rows.isEmpty, view.turn == nil, view.text.isEmpty {
                    Greeting(name: book.title, draft: page.draft)
                }
                ForEach(view.rows.enumerated(), id: \.element.id) { index, row in
                    // one child per row lets the lazy stack skip offscreen dates and bubbles.
                    VStack(spacing: 10) {
                        if row.first, let date = row.date, showDate(date, at: index) {
                            Stamp(date: date)
                        }
                        Bubble(row: row, daemon: book.daemon, target: view.target) { card in
                            selection = CardSheet.Selection(card: card)
                        }
                    }
                }
                if !view.text.isEmpty {
                    Text(view.text).bubble(mine: false)
                }
                if view.turn != nil, view.question == nil {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text(view.activity.isEmpty ? "Working…" : view.activity)
                            .foregroundStyle(.secondary).lineLimit(2)
                        Spacer()
                    }.font(.callout).padding(.horizontal, 10)
                }
                Color.clear.frame(height: 1)
            }
            .frame(maxWidth: 740)
            .padding(.horizontal, 26).padding(.vertical, 14)
            .frame(maxWidth: .infinity)
        }
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .scrollPosition($position)
        .onScrollGeometryChange(for: Layout.self) { geometry in
            Layout(geometry)
        } action: { old, new in
            nearBottom = new.nearBottom
            // Opening Tasks rewraps messages without appending an event.
            // A scrollbar move can change only the offset, with no gesture.
            if scrolling || (old.content == new.content && old.viewport == new.viewport) {
                following = new.nearBottom
            } else {
                if new.nearBottom {
                    following = true
                }
                scrollIfNeeded()
            }
        }
        .onScrollPhaseChange { _, phase in
            scrolling = phase == .interacting || phase == .decelerating
            if phase == .idle {
                following = nearBottom
            }
        }
        .onChange(of: view.cursor) { scrollIfNeeded() }
        .onChange(of: view.text) { scrollIfNeeded() }
        .sheet(item: $selection) { item in
            CardSheet(card: item.card, page: page, book: book)
        }
        .overlay(alignment: .bottom) {
            if !following, !nearBottom {
                Button("Latest", systemImage: "arrow.down") {
                    following = true
                    withAnimation { position.scrollTo(edge: .bottom) }
                }
                .buttonStyle(.glass).clipShape(.capsule).padding(.bottom, 12)
            }
        }
        .safeAreaBar(edge: .bottom) {
            VStack(spacing: 8) {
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
                    Composer(book: book, page: page, view: view, draft: page.draft, focus: $focus)
                }
            }
            .frame(maxWidth: 750)
            .padding(.horizontal, 18).padding(.bottom, 17).padding(.top, 5)
            .frame(maxWidth: .infinity)
            .onChange(of: view.question?.id, initial: true) { previous, question in
                let editor = (NSApp.keyWindow ?? NSApp.mainWindow)?.firstResponder as? NSTextView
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

    private func showDate(_ date: Date, at index: Int) -> Bool {
        guard index > 0, let last = view.rows[index - 1].date else { return true }
        return date.timeIntervalSince(last) >= 600 || !Calendar.current.isDate(date, inSameDayAs: last)
    }

    private func scrollIfNeeded() {
        if following, !scrolling {
            position.scrollTo(edge: .bottom)
        }
    }
}

private struct Stamp: View {
    let date: Date

    var body: some View {
        let day = Calendar.current.isDateInToday(date) ? "Today" : date.formatted(.dateTime.month(.abbreviated).day())
        Text("\(day) \(date.formatted(date: .omitted, time: .shortened))")
            .font(.system(size: 12, weight: .medium)).foregroundStyle(.secondary)
            .padding(.top, 13).padding(.bottom, 3)
    }
}

private struct Greeting: View {
    let name: String
    let draft: Draft

    var body: some View {
        VStack(spacing: 12) {
            Mark(size: 56)
            Text("What can I help with?")
                .font(.system(size: 26, weight: .medium, design: .serif))
            Text("Message \(name) below or start with an example.")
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
