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
                                HStack(alignment: .top) {
                                    Image(systemName: chosen[i].contains(j)
                                        ? (q.multiple ? "checkmark.square.fill" : "largecircle.fill.circle")
                                        : (q.multiple ? "square" : "circle"))
                                        .foregroundStyle(chosen[i].contains(j) ? Color.accentColor : .secondary)
                                        .contentTransition(.symbolEffect(.replace))
                                    VStack(alignment: .leading, spacing: 2) {
                                        HStack {
                                            Text(option.title).foregroundStyle(.primary)
                                            if option.recommended {
                                                Text("Suggested")
                                                    .font(.caption2.weight(.semibold))
                                                    .padding(.horizontal, 6)
                                                    .padding(.vertical, 2)
                                                    .background(.tint.opacity(0.15), in: .capsule)
                                            }
                                        }
                                        if !option.description.isEmpty {
                                            Text(option.description).font(.caption).foregroundStyle(.secondary)
                                        }
                                    }
                                }
                            }
                            .sensoryFeedback(.selection, trigger: chosen[i])
                        }
                        TextField("Your own words", text: $notes[i], axis: .vertical)
                    } header: {
                        Text(inlineMarkdown(q.question)).textCase(nil).font(.headline).foregroundStyle(.primary)
                    } footer: {
                        if !q.hint.isEmpty {
                            Text(q.hint)
                        }
                    }
                }
            }
            .navigationTitle("Question")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Decline", role: .destructive) {
                        submit { await model.withdraw(question) }
                    }
                    .disabled(sending)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Send") {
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
