import EvKit
import SwiftUI

/// A nonblocking question in the feed (#1890): the model asked and kept
/// working. It sits where it was asked and waits there, as long as it
/// takes. Its arrival takes nothing from the reader: no focus, no
/// keyboard, no scroll. Reply opens a sheet; Later folds it to a line,
/// which answers nothing and closes nothing.
struct AsyncQuestionCard: View {
    let item: AsyncQuestionItem
    let model: SessionModel

    private var asks: AsyncQuestions {
        model.asks
    }

    private var id: String {
        item.post.id
    }

    var body: some View {
        Group {
            if asks.later.contains(id), item.status.needsReply {
                folded
            } else {
                card
            }
        }
        // a marker beside the card, not on it: an identifier on the card
        // would replace its buttons' own.
        .background {
            Color.clear.accessibilityElement().accessibilityIdentifier("async-question-\(id)")
        }
    }

    /// Put away with Later: one line, still marked as waiting.
    private var folded: some View {
        Button {
            asks.bringBack(id)
        } label: {
            HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                Image(systemName: "questionmark.bubble")
                    .foregroundStyle(Theme.waiting)
                    .accessibilityHidden(true)
                Text(inlineMarkdown(item.post.questions.first?.question ?? "Question"))
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(1)
                Spacer(minLength: Space.close)
                Text("Show").foregroundStyle(.tint)
            }
            .font(.aside)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Question put away: \(item.post.questions.first?.question ?? "")")
        .accessibilityHint("Shows the question")
        .accessibilityIdentifier("async-show")
    }

    private var card: some View {
        VStack(alignment: .leading, spacing: Space.block) {
            HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                Image(systemName: "questionmark.bubble")
                    .foregroundStyle(item.status
                        .needsReply ? AnyShapeStyle(Theme.waiting) : AnyShapeStyle(Theme.inkDim))
                    .accessibilityHidden(true)
                Text("Question")
                    .font(.eyebrow)
                    .foregroundStyle(Theme.inkDim)
                Spacer(minLength: Space.close)
                Text(status)
                    .font(.meta)
                    .foregroundStyle(statusTone)
                    .accessibilityIdentifier("async-status")
            }
            ForEach(Array(item.post.questions.enumerated()), id: \.offset) { i, q in
                VStack(alignment: .leading, spacing: Space.tight) {
                    Text(inlineMarkdown(q.question))
                        .foregroundStyle(Theme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                    if !q.hint.isEmpty {
                        Text(inlineMarkdown(q.hint))
                            .font(.meta)
                            .foregroundStyle(Theme.inkDim)
                    }
                    if let answers = item.answers, i < answers.count {
                        let words = q.describe(answers[i])
                        let shown = item.fromAssistant && !words.isEmpty ? "From the assistant: \(words)" : words
                        Text(shown)
                            .font(.aside.weight(.medium))
                            .accessibilityLabel("Answer: \(shown)")
                    } else if !q.options.isEmpty {
                        Text(q.options.map { $0.recommended ? "\($0.title) (suggested)" : $0.title }
                            .joined(separator: " · "))
                            .font(.meta)
                            .foregroundStyle(Theme.inkDim)
                    }
                }
                .accessibilityElement(children: .combine)
            }
            if let notice = asks.notices[id] {
                Label(notice, systemImage: "exclamationmark.triangle.fill")
                    .font(.meta)
                    .foregroundStyle(Theme.failed)
                    .accessibilityIdentifier("async-notice")
            }
            actions
        }
        .padding(Space.card)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.raised, in: .rect(cornerRadius: Radius.card))
        .contextMenu {
            if item.status.needsReply, asks.idle(id) {
                Button("Close Question", systemImage: "xmark.circle", role: .destructive) {
                    Task { await asks.close(id, from: item.status) }
                }
            }
        }
    }

    @ViewBuilder
    private var actions: some View {
        switch asks.phases[id] {
        case .preparing?, .sending?:
            Label("Sending…", systemImage: "arrow.up.circle").font(.meta).foregroundStyle(Theme.inkDim)
        case .uncertain?:
            Button("Try Again") { Task { await asks.retry(id) } }
                .buttonStyle(.glass)
                .accessibilityIdentifier("async-retry")
        case let .accepted(_, from)? where from == item.status:
            EmptyView()
        default:
            switch item.status {
            case .open:
                HStack(spacing: Space.close) {
                    Button("Reply") { asks.replying = item.post }
                        .buttonStyle(.glassProminent)
                        .disabled(!model.caughtUp)
                        .accessibilityIdentifier("async-reply")
                    Button("Later") { asks.putAway(id) }
                        .buttonStyle(.glass)
                        .accessibilityIdentifier("async-later")
                }
            case .deliveryInterrupted:
                if let attempt = item.attempt {
                    Button("Resume") { Task { await asks.resume(id, attempt: attempt) } }
                        .buttonStyle(.glassProminent)
                        .disabled(!model.caughtUp)
                        .accessibilityIdentifier("async-resume")
                }
            case .replyQueued, .journaled, .closed:
                EmptyView()
            }
        }
    }

    /// The card's state in words: the journal's, unless this device has
    /// an operation on it the journal does not show yet.
    private var status: String {
        switch asks.phases[id] {
        case .preparing?, .sending?: return "Sending"
        case .uncertain?: return "Not confirmed"
        case let .accepted(request, from)? where from == item.status:
            if case .close = request.action {
                return "Closed"
            }
            return "Reply sent"
        default: break
        }
        switch item.status {
        case .open: return "Waiting for you"
        case .replyQueued: return "Reply sent"
        case .journaled: return item.deliveryUncertain ? "Answered · delivery uncertain" : "Answered"
        case .deliveryInterrupted: return "Delivery interrupted"
        case .closed: return "Closed"
        }
    }

    private var statusTone: Color {
        switch item.status {
        case .open, .deliveryInterrupted: Theme.waiting
        default: Theme.inkDim
        }
    }
}

/// Answers one card: an option or the person's own words for each of its
/// questions. Only opened by a tap on Reply, so a card's arrival never
/// raises the keyboard.
struct AsyncReplySheet: View {
    let post: AsyncPost
    let model: SessionModel
    @Environment(\.dismiss) private var dismiss
    @State private var draft: AsyncDraft
    /// Tall, as the blocking question's sheet: under a long question the
    /// options and the field for own words are out of sight at half height.
    @State private var detent = PresentationDetent.large

    init(post: AsyncPost, model: SessionModel) {
        self.post = post
        self.model = model
        _draft = State(initialValue: model.asks.drafts[post.id] ?? AsyncDraft(post))
    }

    var body: some View {
        NavigationStack {
            ScrollViewReader { form in
                Form {
                    ForEach(Array(post.questions.enumerated()), id: \.offset) { i, q in
                        Section {
                            ForEach(Array(q.options.enumerated()), id: \.offset) { j, option in
                                Button {
                                    choose(i, j, multiple: q.multiple)
                                } label: {
                                    HStack {
                                        VStack(alignment: .leading, spacing: 2) {
                                            Text(option.title).foregroundStyle(Color.primary)
                                            if option.recommended {
                                                Text("Suggested").font(.caption2.weight(.semibold))
                                                    .foregroundStyle(Theme.inkDim)
                                            }
                                            if !option.description.isEmpty {
                                                Text(option.description).font(.caption).foregroundStyle(Theme.inkDim)
                                            }
                                        }
                                        Spacer(minLength: Space.close)
                                        Image(systemName: "checkmark")
                                            .fontWeight(.semibold)
                                            .foregroundStyle(.tint)
                                            .opacity(draft.chosen[i].contains(j) ? 1 : 0)
                                    }
                                }
                                .accessibilityAddTraits(draft.chosen[i].contains(j) ? .isSelected : [])
                            }
                            // words or options, not both: typing clears a choice.
                            TextField(q.options.isEmpty ? "Your answer" : "Or your own words", text: Binding(
                                get: { draft.notes[i] },
                                set: { text in
                                    draft.notes[i] = text
                                    if !text.isEmpty {
                                        draft.chosen[i] = []
                                    }
                                }
                            ), axis: .vertical)
                                .accessibilityIdentifier("async-own-words-\(i)")
                                .staysInView(as: "words-\(i)", in: form)
                        } header: {
                            Text(inlineMarkdown(q.question)).textCase(nil).font(.headline).foregroundStyle(.primary)
                        } footer: {
                            if !q.hint.isEmpty {
                                Text(inlineMarkdown(q.hint))
                            }
                        }
                        .listRowBackground(Theme.raised)
                    }
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .scrollContentBackground(.hidden)
            .background(Theme.background)
            .navigationTitle("Reply")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                // closing sends nothing: the card keeps waiting.
                ToolbarItem(placement: .cancellationAction) {
                    Button(role: .close) { dismiss() }
                }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                Button {
                    let answers = draft.replies
                    dismiss()
                    Task { await model.asks.reply(post, answers: answers) }
                } label: {
                    Text(model.caughtUp ? "Send Reply" : "Reconnecting…")
                        .font(.body.weight(.semibold))
                        .foregroundStyle(Theme.onAccent)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, Space.tight)
                }
                .buttonStyle(.glassProminent)
                .disabled(!draft.answeredAll || !model.caughtUp)
                .accessibilityIdentifier("async-send")
                .padding(Space.close)
                .padding(.horizontal, Space.card - Space.close)
                .background(Theme.background)
            }
        }
        .presentationDetents([.medium, .large], selection: $detent)
        // what was chosen and written stays for the next opening.
        .onChange(of: draft) { _, draft in model.asks.drafts[post.id] = draft }
    }

    private func choose(_ i: Int, _ j: Int, multiple: Bool) {
        draft.notes[i] = ""
        if multiple {
            if draft.chosen[i].contains(j) {
                draft.chosen[i].remove(j)
            } else {
                draft.chosen[i].insert(j)
            }
        } else {
            draft.chosen[i] = draft.chosen[i].contains(j) ? [] : [j]
        }
    }
}

extension AsyncPost: @retroactive Identifiable {}

/// How many cards wait for the person, beside the session's title: a tap
/// brings the first one into view, unfolded. Nothing shows when none waits.
struct WaitingCards: View {
    let model: SessionModel
    let show: (String) -> Void

    var body: some View {
        let waiting = model.state.waitingCards
        if let first = waiting.first {
            Button {
                model.asks.bringBack(first)
                show(AsyncCards.itemID(first))
            } label: {
                // icon and count both: a bar shows a label's icon alone.
                HStack(spacing: Space.tight) {
                    Image(systemName: "questionmark.bubble")
                    Text("\(waiting.count)").monospacedDigit()
                }
                .font(.meta.weight(.semibold))
            }
            .tint(Theme.waiting)
            .accessibilityLabel(waiting.count == 1 ? "1 question waits" : "\(waiting.count) questions wait")
            .accessibilityHint("Shows the first one")
            .accessibilityIdentifier("pending-questions")
        }
    }
}
