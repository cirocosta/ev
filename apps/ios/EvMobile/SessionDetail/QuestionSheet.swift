import EvKit
import SwiftUI

struct QuestionSheet: View {
    let model: SessionModel
    @Environment(\.dismiss) private var dismiss
    /// The session's draft for this question: closing the sheet keeps it.
    @State private var draft: QuestionDraft
    @State private var detent: PresentationDetent
    @State private var confirmingDecline = false
    /// The question waited when the sheet opened: one that stops waiting
    /// meanwhile was settled elsewhere. State, so it keeps the value of
    /// the opening: the parent builds the sheet again on every change.
    @State private var waited: Bool

    init(question: Question, model: SessionModel) {
        self.model = model
        // tall: more room for the options and less to scroll; a person
        // can pull it down to see the feed (#1551).
        _detent = State(initialValue: .large)
        // a question the session no longer holds gets a draft of its own.
        let kept = model.questionDraft.flatMap { $0.asked == question ? $0 : nil }
        _draft = State(initialValue: kept ?? QuestionDraft(question))
        _waited = State(initialValue: model.waitingQuestion?.id == question.id)
    }

    /// Answered or withdrawn by another client, or by the model's turn
    /// ending, while the sheet was open; or the session's history started
    /// over in another life, or asked something else, and this draft is
    /// no longer the session's, even for the same id. Not while this
    /// sheet's own send is out: its answer closes the sheet, its refusal
    /// shows this.
    private var settled: Bool {
        waited && model.questionDraft !== draft && !draft.sending && !draft.taken
    }

    private var updatedDraft: QuestionDraft? {
        guard let latest = model.questionDraft, latest.question == draft.question, latest.asked != draft.asked
        else { return nil }
        return latest
    }

    var body: some View {
        NavigationStack {
            Group {
                // said in place, not closed under the person: they may
                // be mid-sentence, and a sheet that vanishes says nothing.
                if settled {
                    ContentUnavailableView {
                        if updatedDraft != nil {
                            Label("Question Updated", systemImage: "text.bubble")
                        } else {
                            Label("No Longer Waiting", systemImage: "checkmark.bubble")
                        }
                    } description: {
                        if updatedDraft == nil {
                            Text("This question was answered or withdrawn elsewhere.")
                        }
                    } actions: {
                        if updatedDraft != nil {
                            Button("Show Updated Question") {
                                if let updatedDraft {
                                    draft = updatedDraft
                                }
                            }
                            .buttonStyle(.glassProminent)
                        }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(Theme.background)
                } else {
                    form
                }
            }
            .navigationTitle("Question")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if settled {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { dismiss() }
                    }
                } else {
                    // closing answers nothing: the question keeps waiting.
                    ToolbarItem(placement: .cancellationAction) {
                        Button(role: .close) { dismiss() }
                    }
                }
            }
        }
        .presentationDetents([.medium, .large], selection: $detent)
        .alert("Decline this question?", isPresented: $confirmingDecline) {
            Button("Cancel", role: .cancel) {}
            Button("Decline", role: .destructive) { model.decline(draft) }
        } message: {
            Text("The session will continue without your answer.")
        }
        .onChange(of: settled) { _, settled in
            if settled {
                confirmingDecline = false
            }
        }
        // the server took this question's answer or decline. a reply of
        // another question's draft never closes this one.
        .onChange(of: draft.taken, initial: true) { _, taken in
            if taken {
                dismiss()
            }
        }
    }

    private var form: some View {
        @Bindable var draft = draft
        return ScrollViewReader { form in
            Form {
                if let failure = draft.failure {
                    Label(failure, systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(Theme.failed)
                    // control is the person's to take: then they answer again.
                    if failure == SessionModel.controlRefusal {
                        Button("Take Control") {
                            Task { draft.failure = await model.takeControl() }
                        }
                        .disabled(model.claiming)
                        .accessibilityIdentifier("take-control")
                    }
                }
                ForEach(Array(draft.asked.questions.enumerated()), id: \.offset) { i, q in
                    Section {
                        ForEach(Array(q.options.enumerated()), id: \.offset) { j, option in
                            Button {
                                toggle(i, j, multiple: q.multiple)
                            } label: {
                                OptionLabel(option: option, multiple: q.multiple, selected: draft.chosen[i].contains(j))
                            }
                            .accessibilityAddTraits(draft.chosen[i].contains(j) ? .isSelected : [])
                        }
                        TextField("Your own words", text: $draft.notes[i], axis: .vertical)
                            // a disabled field keeps its text's full contrast:
                            // dimmed as the options are, it reads as frozen too.
                            .opacity(draft.sending ? 0.4 : 1)
                            .accessibilityIdentifier("own-words-\(i)")
                            .staysInView(as: "words-\(i)", in: form)
                    } header: {
                        Text(inlineMarkdown(q.question)).textCase(nil).font(.headline).foregroundStyle(.primary)
                    } footer: {
                        if !q.hint.isEmpty {
                            // models write `code` in hints as in questions.
                            Text(inlineMarkdown(q.hint))
                        }
                    }
                    .listRowBackground(Theme.raised)
                    // what was sent is what the answer says: edits made while
                    // it is out would be lost when it is taken. Close stays.
                    .disabled(draft.sending)
                }
                // declining ends the question, so it sits apart from the
                // close button, which costs nothing.
                Section {
                    Button("Decline to Answer", role: .destructive) {
                        confirmingDecline = true
                    }
                    // as Send: nothing goes until the feed is caught up.
                    .disabled(draft.sending || !model.caughtUp)
                    .accessibilityIdentifier("decline-answer")
                }
                .listRowBackground(Theme.raised)
            }
        }
        // the keyboard follows a drag down and goes, as in Messages.
        .scrollDismissesKeyboard(.interactively)
        // the app's own paper, as every other page and sheet: the
        // system's cool gray, or glass with the feed showing through,
        // reads as another app.
        .scrollContentBackground(.hidden)
        .background(Theme.background)
        // once per change, not once per option that watches it.
        .sensoryFeedback(.selection, trigger: draft.chosen)
        // the answer is sent from the bottom of the sheet, full width,
        // under the thumb and in view at either height: where the
        // system's own sheets put their one action.
        .safeAreaInset(edge: .bottom, spacing: 0) {
            Button {
                model.answer(draft)
            } label: {
                // said, not refused on a tap: a replay is coming in, and
                // the answer can go once it is.
                Text(draft.sending ? "Sending" : model.caughtUp ? "Send Answer" : "Reconnecting…")
                    .font(.body.weight(.semibold))
                    .foregroundStyle(Theme.onAccent)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, Space.tight)
            }
            .buttonStyle(.glassProminent)
            .disabled(draft.sending || !draft.answeredAll || !model.caughtUp)
            .accessibilityIdentifier("send-answer")
            .padding(.horizontal, Space.card)
            .padding(.top, Space.close)
            .padding(.bottom, Space.close)
            // on the sheet's paper, so options scrolled under it do
            // not show through the button.
            .background(Theme.background)
        }
    }

    private func toggle(_ i: Int, _ j: Int, multiple: Bool) {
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

/// What a person chose and wrote for one waiting question, and the state
/// of its send. The session holds it, not the sheet, so closing the sheet
/// by its button or a swipe loses nothing (#1547). It lives in memory
/// only, and only while its question waits: another question gets a new
/// one, and an answer recorded ends it. A journal that starts over keeps
/// it when its replay asks the same question in the same life (#1681).
@MainActor @Observable
final class QuestionDraft {
    let question: String
    /// The question as asked: a replay that asks it again under its id
    /// but says something else is another question.
    let asked: Question
    var chosen: [Set<Int>]
    var notes: [String]
    /// An answer or a decline on its way: one at a time.
    var sending = false
    /// Tapped, and its send not yet begun: a reset meanwhile clears it,
    /// and the send stops before it goes (#1718).
    @ObservationIgnored var queued = false
    /// Why the last one was refused; the edits stay for a retry.
    var failure: String?
    /// The server took an answer or a decline.
    var taken = false

    init(_ question: Question) {
        self.question = question.id
        asked = question
        chosen = Array(repeating: [], count: question.questions.count)
        notes = Array(repeating: "", count: question.questions.count)
    }

    var replies: [Reply] {
        chosen.indices.map { Reply(chosen: chosen[$0], note: notes[$0]) }
    }

    /// By the replies that would be sent, so Send turns on only for an
    /// answer that says something.
    var answeredAll: Bool {
        replies.allSatisfy(\.answers)
    }
}

/// One option, marked as iOS marks a choice: a trailing checkmark for
/// one of many, as in Settings; a leading circle for any of many, as
/// Mail selects.
private struct OptionLabel: View {
    let option: QueryOption
    let multiple: Bool
    let selected: Bool
    /// Off while an answer is out: the labels set their own colours, so
    /// the system's dimming of a disabled button does not show.
    @Environment(\.isEnabled) private var enabled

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
        // as the system dims a disabled control, the choice still legible.
        .opacity(enabled ? 1 : 0.4)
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
                            let words = describe(q, answer.answers[i])
                            let shown = answer.fromAssistant && !words.isEmpty ? "From the assistant: \(words)" : words
                            Text(shown).accessibilityLabel("Answer: \(shown)")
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
