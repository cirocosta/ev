import AssistantKit
import EvKit
import SwiftUI

struct QuestionForm: View {
    let view: Conversation
    let question: Question
    let page: Page
    let daemon: Daemon
    @State private var replies: [Int: Reply] = [:]
    @State private var sending = false
    @State private var issue: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    ForEach(question.questions.indices, id: \.self) { i in
                        response(at: i, query: question.questions[i])
                    }
                }
            }.frame(maxHeight: 158)
            if let issue {
                Text(issue).font(.callout).foregroundStyle(.secondary)
            }
            HStack {
                Spacer()
                Button("Decline") { submit(nil) }
                Button("Answer") { submit(question.questions.indices.compactMap { replies[$0] }) }
                    .buttonStyle(.borderedProminent)
                    .disabled(!ready)
            }
        }
        .disabled(sending)
        .padding(14)
        .glassEffect(.regular, in: .rect(cornerRadius: 20))
    }

    private var ready: Bool {
        !question.questions.isEmpty && question.questions.indices.allSatisfy { index in
            guard let value = replies[index] else { return false }
            return !value.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !value.options.isEmpty
        }
    }

    private func response(at index: Int, query: Query) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            Text(query.question).fontWeight(.medium)
            if !query.hint.isEmpty {
                Text(query.hint).foregroundStyle(.secondary)
            }
            ForEach(query.options.indices, id: \.self) { i in
                let choice = query.options[i]
                let selected = replies[index]?.options.contains(i) == true
                Button {
                    var chosen = query.multiple ? (replies[index]?.options ?? []) : []
                    if selected {
                        chosen.removeAll { $0 == i }
                    } else {
                        chosen.append(i)
                    }
                    replies[index] = Reply(options: chosen.sorted())
                } label: {
                    HStack(alignment: .firstTextBaseline) {
                        let shape = query.multiple ? "square" : "circle"
                        Image(systemName: selected ? "checkmark.\(shape).fill" : shape)
                        VStack(alignment: .leading) {
                            Text(choice.title)
                            if !choice.description.isEmpty {
                                Text(choice.description).font(.callout).foregroundStyle(.secondary)
                            }
                        }
                    }
                }
                .buttonStyle(.plain)
                .accessibilityValue(selected ? "Selected" : "Not selected")
            }
            TextField("Your answer", text: Binding(get: { replies[index]?.text ?? "" }, set: { value in
                replies[index] = Reply(text: value)
            }), axis: .vertical)
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    private func submit(_ answers: [Reply]?) {
        guard !sending, page.connected, page.view?.question?.id == question.id else { return }
        sending = true
        Task {
            do { try await daemon.answer(view, replies: answers) }
            catch {
                issue = "Check the question before trying again. \(error.localizedDescription)"
                sending = false
            }
        }
    }
}
