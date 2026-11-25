import EvKit
import SwiftUI

struct QuestionSheet: View {
    let question: Question
    let model: SessionModel
    @Environment(\.dismiss) private var dismiss
    @State private var chosen: [Set<Int>]
    @State private var notes: [String]
    @State private var sending = false
    @State private var failure: String?
    @State private var detent: PresentationDetent

    init(question: Question, model: SessionModel) {
        self.question = question
        self.model = model
        _detent = State(initialValue: Self.fitsMedium(question) ? .medium : .large)
        _chosen = State(initialValue: Array(repeating: [], count: question.questions.count))
        _notes = State(initialValue: Array(repeating: "", count: question.questions.count))
    }

    var body: some View {
        NavigationStack {
            Form {
                if let failure {
                    Label(failure, systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(Theme.failed)
                }
                ForEach(Array(question.questions.enumerated()), id: \.offset) { i, q in
                    Section {
                        ForEach(Array(q.options.enumerated()), id: \.offset) { j, option in
                            Button {
                                toggle(i, j, multiple: q.multiple)
                            } label: {
                                OptionLabel(option: option, multiple: q.multiple, selected: chosen[i].contains(j))
                            }
                            .accessibilityAddTraits(chosen[i].contains(j) ? .isSelected : [])
                        }
                        TextField("Your own words", text: $notes[i], axis: .vertical)
                            .accessibilityIdentifier("own-words-\(i)")
                    } header: {
                        Text(inlineMarkdown(q.question)).textCase(nil).font(.headline).foregroundStyle(.primary)
                    } footer: {
                        if !q.hint.isEmpty {
                            // models write `code` in hints as in questions.
                            Text(inlineMarkdown(q.hint))
                        }
                    }
                    .listRowBackground(Theme.raised)
                }
                // declining ends the question, so it sits apart from the
                // close button, which costs nothing.
                Section {
                    Button("Decline to Answer", role: .destructive) {
                        submit { await model.withdraw(question) }
                    }
                    .disabled(sending)
                }
                .listRowBackground(Theme.raised)
            }
            // the keyboard follows a drag down and goes, as in Messages.
            .scrollDismissesKeyboard(.interactively)
            // the app's own paper, as every other page and sheet: the
            // system's cool gray, or glass with the feed showing through,
            // reads as another app.
            .scrollContentBackground(.hidden)
            .background(Theme.background)
            // once per change, not once per option that watches it.
            .sensoryFeedback(.selection, trigger: chosen)
            .navigationTitle("Question")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                // closing answers nothing: the question keeps waiting.
                ToolbarItem(placement: .cancellationAction) {
                    Button(role: .close) { dismiss() }
                }
            }
            // the answer is sent from the bottom of the sheet, full width,
            // under the thumb and in view at either height: where the
            // system's own sheets put their one action.
            .safeAreaInset(edge: .bottom, spacing: 0) {
                Button {
                    let sent = replies
                    submit { await model.answer(question, replies: sent) }
                } label: {
                    Text(sending ? "Sending" : "Send Answer")
                        .font(.body.weight(.semibold))
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, Space.tight)
                }
                .buttonStyle(.glassProminent)
                .disabled(sending || !answeredAll)
                .accessibilityIdentifier("send-answer")
                .padding(.horizontal, Space.card)
                .padding(.top, Space.close)
                .padding(.bottom, Space.close)
                // on the sheet's paper, so options scrolled under it do
                // not show through the button.
                .background(Theme.background)
            }
        }
        .presentationDetents([.medium, .large], selection: $detent)
    }

    /// Whether the whole question shows at the medium height: one short
    /// question with a few undescribed options. Anything more opens tall,
    /// so the options are in view without a drag (#1551).
    nonisolated static func fitsMedium(_ question: Question) -> Bool {
        guard question.questions.count == 1, let q = question.questions.first else { return false }
        return q.question.count <= 120 && q.options.count <= 3 && q.options.allSatisfy(\.description.isEmpty)
            && q.hint.isEmpty
    }

    /// Sends, and dismisses only once the server accepted: on a failure
    /// the choices stay and the error shows here.
    private func submit(_ send: @escaping () async -> String?) {
        sending = true
        failure = nil
        Task {
            if let why = await send() {
                failure = why
                sending = false
            } else {
                dismiss()
            }
        }
    }

    private var replies: [Reply] {
        question.questions.indices.map { Reply(chosen: chosen[$0], note: notes[$0]) }
    }

    /// By the replies that would be sent, so the button turns on only for
    /// an answer that says something.
    private var answeredAll: Bool {
        replies.allSatisfy(\.answers)
    }

    private func toggle(_ i: Int, _ j: Int, multiple: Bool) {
        if multiple {
            if chosen[i].contains(j) {
                chosen[i].remove(j)
            } else {
                chosen[i].insert(j)
            }
        } else {
            chosen[i] = chosen[i].contains(j) ? [] : [j]
        }
    }
}

/// One option, marked as iOS marks a choice: a trailing checkmark for
/// one of many, as in Settings; a leading circle for any of many, as
/// Mail selects.
private struct OptionLabel: View {
    let option: QueryOption
    let multiple: Bool
    let selected: Bool

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            if multiple {
                Image(systemName: selected ? "checkmark.circle.fill" : "circle")
                    .foregroundStyle(selected ? AnyShapeStyle(.tint) : AnyShapeStyle(Theme.faint))
                    .contentTransition(.symbolEffect(.replace))
            }
            VStack(alignment: .leading, spacing: 2) {
                // the color itself: inside a button, the primary style is its tint.
                Text(option.title).foregroundStyle(Color.primary)
                if option.recommended {
                    // on a line of its own: beside the title it squeezed a
                    // long one into a narrow column. a hint, not a call to
                    // act, so it stays neutral.
                    Text("Suggested")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(Theme.inkDim)
                }
                if !option.description.isEmpty {
                    Text(option.description).font(.caption).foregroundStyle(Theme.inkDim)
                }
            }
            if !multiple {
                Spacer(minLength: 8)
                // always laid out, so choosing does not reflow the row.
                Image(systemName: "checkmark")
                    .fontWeight(.semibold)
                    .foregroundStyle(.tint)
                    .opacity(selected ? 1 : 0)
            }
        }
    }
}

/// A question in the feed: part of the record, and quiet. What waits for a
/// person is in the bottom bar, once, where it can be acted on; the feed
/// only marks where it was asked, and afterwards what was said. Shown as
/// a card too, right above its own banner, the same question read twice.
struct QuestionRow: View {
    let item: QuestionItem

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Space.close) {
            Image(systemName: "questionmark.bubble")
                .font(.aside)
                .foregroundStyle(item.answer == nil ? AnyShapeStyle(Theme.waiting) : AnyShapeStyle(Theme.inkDim))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: Space.item) {
                ForEach(Array(item.question.questions.enumerated()), id: \.offset) { i, q in
                    VStack(alignment: .leading, spacing: Space.hair) {
                        // quiet to the eye, but still said as what they
                        // are: a question, and its answer.
                        Text(inlineMarkdown(q.question))
                            .foregroundStyle(Theme.inkDim)
                            .accessibilityLabel("Question: \(String(inlineMarkdown(q.question).characters))")
                        if let answer = item.answer, i < answer.answers.count {
                            Text(describe(q, answer.answers[i]))
                                .accessibilityLabel("Answer: \(describe(q, answer.answers[i]))")
                        }
                    }
                    .accessibilityElement(children: .combine)
                }
                if let answer = item.answer, answer.answers.isEmpty {
                    Text(answer.reason.isEmpty ? "Withdrawn" : "Withdrawn: \(answer.reason)")
                        .foregroundStyle(Theme.inkDim)
                }
            }
        }
        .font(.aside)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func describe(_ q: Query, _ r: Reply) -> String {
        let titles = r.options.compactMap { $0 < q.options.count ? q.options[$0].title : nil }
        return (titles + (r.text.isEmpty ? [] : [r.text])).joined(separator: ", ")
    }
}
