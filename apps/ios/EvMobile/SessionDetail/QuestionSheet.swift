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

    init(question: Question, model: SessionModel) {
        self.question = question
        self.model = model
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
                ToolbarItem(placement: .confirmationAction) {
                    Button("Send", role: .confirm) {
                        let replies = question.questions.indices.map {
                            Reply(
                                options: chosen[$0].sorted(),
                                text: notes[$0].trimmingCharacters(in: .whitespacesAndNewlines)
                            )
                        }
                        submit { await model.answer(question, replies: replies) }
                    }
                    .disabled(sending || !answeredAll)
                }
            }
        }
        .presentationDetents([.medium, .large])
    }

    /// Sends, and dismisses only once the server accepted: on a failure
    /// the choices stay and the error shows here.
    private func submit(_ send: @escaping () async -> Bool) {
        sending = true
        failure = nil
        Task {
            if await send() {
                dismiss()
            } else {
                failure = model.error ?? "Could not send."
                sending = false
            }
        }
    }

    private var answeredAll: Bool {
        question.questions.indices
            .allSatisfy { !chosen[$0].isEmpty || !notes[$0].trimmingCharacters(in: .whitespaces).isEmpty }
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
                    .foregroundStyle(selected ? AnyShapeStyle(.tint) : AnyShapeStyle(.tertiary))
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
                        .foregroundStyle(Color.secondary)
                }
                if !option.description.isEmpty {
                    Text(option.description).font(.caption).foregroundStyle(Color.secondary)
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

/// A question in the feed: what was asked, and what was answered.
/// A question in the feed. While it waits it is a card on the wash that
/// means "this waits for you". Once answered it is part of the record: a
/// quiet line with the question and, under it, what was said.
struct QuestionRow: View {
    let item: QuestionItem

    var body: some View {
        if item.answer == nil {
            content
                .padding(Space.block)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Theme.waitingWash, in: .rect(cornerRadius: Radius.card))
        } else {
            content
        }
    }

    private var content: some View {
        let waits = item.answer == nil
        return VStack(alignment: .leading, spacing: Space.close) {
            if waits {
                Label("Question", systemImage: "questionmark.bubble")
                    .font(.eyebrow)
                    .foregroundStyle(Theme.waiting)
            }
            ForEach(Array(item.question.questions.enumerated()), id: \.offset) { i, q in
                VStack(alignment: .leading, spacing: Space.hair) {
                    // quiet to the eye once answered, but still said as
                    // what they are: a question, and its answer.
                    Text(inlineMarkdown(q.question))
                        .font(waits ? .subheadline.weight(.medium) : .aside)
                        .foregroundStyle(waits ? .primary : .secondary)
                        .accessibilityLabel("Question: \(String(inlineMarkdown(q.question).characters))")
                    if let answer = item.answer, i < answer.answers.count {
                        Text(describe(q, answer.answers[i]))
                            .font(.aside)
                            .accessibilityLabel("Answer: \(describe(q, answer.answers[i]))")
                    }
                }
                .accessibilityElement(children: .combine)
            }
            if let answer = item.answer, answer.answers.isEmpty {
                Text(answer.reason.isEmpty ? "Withdrawn" : "Withdrawn: \(answer.reason)")
                    .font(.aside)
                    .foregroundStyle(.secondary)
            } else if waits {
                Text("Waiting for your answer")
                    .font(.meta)
                    .foregroundStyle(Theme.waiting)
            }
        }
    }

    private func describe(_ q: Query, _ r: Reply) -> String {
        let titles = r.options.compactMap { $0 < q.options.count ? q.options[$0].title : nil }
        return (titles + (r.text.isEmpty ? [] : [r.text])).joined(separator: ", ")
    }
}
