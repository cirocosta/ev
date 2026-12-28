import AssistantKit
import EvKit
import SwiftUI

struct CardSheet: View {
    struct Selection: Identifiable {
        let card: AsyncQuestionItem
        var id: String {
            card.post.id
        }
    }

    let card: AsyncQuestionItem
    let page: Page
    let book: Notebook
    @Environment(\.dismiss) private var dismiss
    @State private var replies: [Int: Reply] = [:]
    @State private var sending = false
    @State private var issue: String?
    @State private var refused = false
    @State private var takingControl = false
    @State private var closing = false
    @FocusState private var focus: ConversationField?

    private var controller: String {
        page.view?.controller ?? ""
    }

    private var needsControl: Bool {
        refused || !controller.isEmpty && controller != book.daemon.client
    }

    private var questions: [Query] {
        card.post.questions
    }

    private var current: Bool {
        book.page === page && book.writable && page.view?.cards.contains {
            $0.post == card.post && $0.status == card.status && $0.attempt == card.attempt
        } == true
    }

    private var saved: Bool {
        book.savedQuestions.contains { $0.target == page.target && $0.request.target.question == card.post.id }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(card.status == .open ? "Question from \(book.title)" : "Interrupted answer").font(.title2.bold())
            if card.status == .open {
                QuestionFields(
                    questions: questions, replies: $replies, separateText: true,
                    focus: $focus, answer: answer,
                )
                .disabled(!current || saved)
                .onAppear { focus = .answer(0) }
            } else {
                ScrollView {
                    Questions(questions: questions, replies: card.answers)
                }
            }
            if let issue {
                Text(issue).textSelection(.enabled).foregroundStyle(.red)
            } else if !current {
                Text("This question changed or the chapter disconnected. Check the conversation.")
            } else if saved {
                Text("Check the unconfirmed action in Drafts before trying again.")
            } else if needsControl {
                Text("Another client has control. Taking control lets you review the answer before sending it.")
            } else if card.status == .deliveryInterrupted {
                Text("The server stopped before it delivered your answer. Resume to send the saved reply.")
            } else if questions.contains(where: { !$0.options.isEmpty }) {
                Text("Choose an option or type your own answer. The assistant can keep working while you decide.")
                    .foregroundStyle(.secondary)
            } else {
                Text("The assistant can keep working while you decide.").foregroundStyle(.secondary)
            }
            actions
        }
        .padding(22)
        .frame(width: 440, height: 370)
        .disabled(sending)
        .interactiveDismissDisabled(sending)
        .onChange(of: controller) { _, _ in
            refused = false
            takingControl = false
        }
    }

    private var actions: some View {
        HStack {
            Button(saved || !current ? "Done" : "Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
            Spacer()
            if current, !saved {
                if needsControl {
                    Button("Take Control…") { takingControl = true }
                        .confirmationDialog("Take control of this chapter?", isPresented: $takingControl) {
                            Button("Take Control") { claim() }
                        } message: {
                            Text("The other client will lose control. This does not send your answer.")
                        }
                } else {
                    Button("Close Question…") { closing = true }
                        .confirmationDialog("Close this question?", isPresented: $closing) {
                            Button("Close Question", role: .destructive) { submit(.close) }
                        } message: {
                            Text("This closes the card for everyone without sending an answer.")
                        }
                    if card.status == .open {
                        Button("Answer", action: answer)
                            .buttonStyle(.borderedProminent)
                            .keyboardShortcut(.return, modifiers: .command)
                            .disabled(!QuestionFields.ready(questions, replies: replies))
                    } else if let attempt = card.attempt, !card.deliveryUncertain {
                        Button("Resume") { submit(.resume(interruptedInput: attempt)) }
                            .buttonStyle(.borderedProminent)
                    }
                }
            }
        }
    }

    private func claim() {
        guard current, needsControl, !sending, !saved else { return }
        sending = true
        issue = nil
        let previous = controller
        Task {
            defer { sending = false }
            guard current, previous == controller else { return }
            do {
                try await book.daemon.claim(page.target)
                refused = false
            } catch {
                issue = error.localizedDescription
            }
        }
    }

    private func answer() {
        guard QuestionFields.ready(questions, replies: replies) else { return }
        submit(.reply(questions.indices.compactMap { replies[$0] }))
    }

    private func submit(_ action: AsyncAction) {
        guard current, !needsControl, !sending, !saved else { return }
        sending = true
        issue = nil
        Task {
            defer { sending = false }
            do {
                switch try await book.respond(action, to: card, on: page) {
                case .accepted: dismiss()
                case .needsControl: refused = true
                case let .refused(detail): issue = detail
                case .uncertain:
                    issue = "The server may have received this action. Check it in Drafts."
                }
            } catch {
                issue = error.localizedDescription
            }
        }
    }
}
