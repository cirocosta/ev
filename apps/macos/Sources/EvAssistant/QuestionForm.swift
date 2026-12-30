import AssistantKit
import EvKit
import SwiftUI

struct QuestionForm: View {
    let view: Conversation
    @Bindable var response: AnswerDraft
    let page: Page
    let book: Notebook
    @FocusState.Binding var focus: ConversationField?
    @State private var sending = false
    @State private var issue: String?
    @State private var refused = false
    @State private var confirmControl = false

    private var question: Question {
        response.question
    }

    private var needsControl: Bool {
        refused || !view.controller.isEmpty && view.controller != book.daemon.client
    }

    private var current: Bool {
        book.page === page && book.writable && page.draft.answer === response && response.matches(view)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            QuestionFields(
                questions: question.questions, replies: $response.replies, separateText: false,
                focus: $focus, answer: answer,
            )
            .frame(maxHeight: 158)
            if let issue {
                Text(issue).font(.callout).foregroundStyle(.secondary)
            }
            HStack {
                if needsControl {
                    Text("Another client has control.").foregroundStyle(.secondary)
                    Spacer()
                    Button("Take Control…") { confirmControl = true }
                        .confirmationDialog("Take control of this chapter?", isPresented: $confirmControl) {
                            Button("Take Control") { claim() }
                        } message: {
                            Text("The other client will lose control. You can review your answer before sending it.")
                        }
                } else {
                    Spacer()
                    Button("Decline") { submit(nil) }
                    Button("Answer", action: answer)
                        .buttonStyle(.borderedProminent)
                        .keyboardShortcut(focus == .message ? nil : KeyboardShortcut(.return, modifiers: .command))
                        .disabled(!QuestionFields.ready(question.questions, replies: response.replies))
                }
            }
        }
        .onChange(of: view.controller) { _, _ in
            refused = false
            confirmControl = false
        }
        .disabled(sending)
        .padding(14)
        .glassEffect(.regular, in: .rect(cornerRadius: 20))
    }

    private func claim() {
        guard !sending, current, needsControl, page.view?.controller == view.controller else { return }
        sending = true
        issue = nil
        Task {
            defer { sending = false }
            do {
                try await book.daemon.claim(view.target)
                refused = false
            } catch {
                issue = "Check who has control. \(error.localizedDescription)"
            }
        }
    }

    private func answer() {
        guard QuestionFields.ready(question.questions, replies: response.replies) else { return }
        submit(question.questions.indices.compactMap { response.replies[$0] })
    }

    private func submit(_ answers: [Reply]?) {
        guard !sending, current, !needsControl else { return }
        sending = true
        issue = nil
        Task {
            do {
                try await book.daemon.answer(view, replies: answers)
            } catch DaemonError.refused(409, "not_controller", _, _) {
                refused = true
                sending = false
            } catch {
                issue = "Check the question before trying again. \(error.localizedDescription)"
                sending = false
            }
        }
    }
}

struct QuestionFields: View {
    let questions: [Query]
    @Binding var replies: [Int: Reply]
    let separateText: Bool
    @FocusState.Binding var focus: ConversationField?
    let answer: () -> Void

    var body: some View {
        ScrollViewReader { reader in
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    ForEach(questions.indices, id: \.self) { i in
                        response(at: i, query: questions[i]).padding(3).id(i)
                    }
                }
            }
            .onChange(of: focus, initial: true) { _, field in
                if case let .answer(index) = field {
                    reader.scrollTo(index, anchor: .bottom)
                }
            }
        }
    }

    static func ready(_ questions: [Query], replies: [Int: Reply]) -> Bool {
        !questions.isEmpty && questions.indices.allSatisfy { answered(replies[$0]) }
    }

    private static func answered(_ value: Reply?) -> Bool {
        guard let value else { return false }
        return !value.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !value.options.isEmpty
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
                    replies[index, default: Reply()].options = chosen.sorted()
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
                .disabled(separateText && replies[index]?.text.isEmpty == false)
                .accessibilityValue(selected ? "Selected" : "Not selected")
            }
            TextField("Your answer", text: Binding(get: { replies[index]?.text ?? "" }, set: { value in
                replies[index, default: Reply()].text = value
            }), axis: .vertical)
                .accessibilityLabel("Your answer to \(query.question)")
                .disabled(separateText && replies[index]?.options.isEmpty == false)
                .focused($focus, equals: .answer(index))
                .onSendReturn {
                    if let next = questions.indices.first(where: { !Self.answered(replies[$0]) }) {
                        focus = .answer(next)
                    } else {
                        answer()
                    }
                }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }
}
