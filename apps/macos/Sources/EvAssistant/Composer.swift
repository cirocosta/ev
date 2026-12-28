import AssistantKit
import EvKit
import SwiftUI
import UniformTypeIdentifiers

extension View {
    func onSendReturn(_ action: @escaping () -> Void) -> some View {
        onKeyPress(.return, phases: .down) { press in
            let editor = NSApp.keyWindow?.firstResponder as? NSTextView
            if editor?.hasMarkedText() == true {
                return .ignored
            }
            if press.modifiers.contains(.shift) || press.modifiers.contains(.option) {
                guard let editor else { return .ignored }
                editor.insertNewlineIgnoringFieldEditor(nil)
                return .handled
            }
            action()
            return .handled
        }
    }
}

struct Composer: View {
    let book: Notebook
    let page: Page
    let view: Conversation
    @Bindable var draft: Draft
    @FocusState.Binding var focus: ConversationField?
    @Environment(\.appearsActive) private var active
    @State private var choosingImage = false
    @State private var editingUnconfirmed = false
    @State private var confirmStop = false
    @State private var stopTarget: String?
    @State private var stopping = false

    private var writable: Bool {
        book.page === page && book.writable && page.view?.lineage == view.lineage
    }

    private var canSend: Bool {
        writable && page.view?.question == nil && draft.pending == nil && !draft.busy && draft.hasContent
    }

    private var canStop: Bool {
        writable && !stopping && !draft.busy && view.turn != nil && page.view?.turn == view.turn
    }

    private var stopCommand: StopTurn? {
        guard active, canStop, !confirmStop, let turn = view.turn else { return nil }
        return StopTurn(page: page.id, turn: turn) {
            guard NSApp.keyWindow?.isSheet == false else { return }
            stop(takeControl: false)
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            if draft.pending != nil, !draft.busy {
                recovery
            } else if let notice = draft.notice {
                HStack {
                    Text(notice).textSelection(.enabled)
                    Spacer()
                    Button("Dismiss", systemImage: "xmark") { draft.notice = nil }
                        .labelStyle(.iconOnly)
                }.font(.callout)
            }
            if !draft.attachments.isEmpty {
                attachments
            }
            if view.planning || view.waiting > 0 {
                HStack {
                    if view.planning {
                        Label("Plan", systemImage: "list.number")
                    }
                    if view.waiting > 0 {
                        Text("\(view.waiting) queued")
                    }
                }.foregroundStyle(.secondary).font(.callout)
            }
            if writable, view.question != nil, focus == .message {
                Text("Press Return to go to the question. Your draft stays here.")
                    .font(.callout).foregroundStyle(.secondary)
            }
            field
        }
        .padding(.horizontal, 13).padding(.vertical, 10)
        .glassEffect(.regular, in: .rect(cornerRadius: 23))
        .focusedSceneValue(\.stopTurn, stopCommand)
        .fileImporter(isPresented: $choosingImage, allowedContentTypes: [.jpeg, .png, .gif]) { result in
            guard writable else { return }
            switch result {
            case let .success(url): Task { await draft.attach(url, via: book.daemon) }
            case let .failure(error): draft.notice = error.localizedDescription
            }
        }
        .confirmationDialog("Edit Unconfirmed Message?", isPresented: $editingUnconfirmed) {
            Button("Edit as a New Message", role: .destructive) { Task { await draft.edit() } }
        } message: {
            Text("The original may have been delivered. Sending the edited text can start a second turn.")
        }
        .confirmationDialog("Another client has control", isPresented: $confirmStop) {
            Button("Take Control and Stop", role: .destructive) {
                if stopTarget == view.turn {
                    stop(takeControl: true)
                }
            }
        } message: { Text("Stop this turn only if it is still running.") }
    }

    private var field: some View {
        HStack(alignment: .bottom, spacing: 10) {
            Button("Attach Image", systemImage: "plus") { choosingImage = true }
                .buttonStyle(.plain).labelStyle(.iconOnly).font(.system(size: 18))
                .frame(width: 24, height: 30)
                .help("Attach a PNG, JPEG or GIF to this chapter")
                .disabled(!writable || draft.pending != nil || draft.busy || draft.attachments.count >= 8)
            TextField("Message \(book.title)", text: $draft.text, axis: .vertical)
                .textFieldStyle(.plain).font(.system(size: 15))
                .lineLimit(1 ... 10).padding(.vertical, 6)
                .accessibilityIdentifier("composer")
                .focused($focus, equals: .message)
                .disabled(draft.pending != nil || draft.busy || view.closed)
                .onSendReturn {
                    if writable, view.question != nil {
                        focus = .answer(0)
                    } else {
                        send()
                    }
                }
            if draft.busy {
                ProgressView().controlSize(.small).frame(width: 30, height: 30)
            } else {
                if view.turn != nil {
                    Button { stop(takeControl: false) } label: {
                        Image(systemName: "stop.fill").font(.system(size: 12)).frame(width: 30, height: 30)
                            .background(.quaternary, in: .circle)
                    }
                    .buttonStyle(.plain).disabled(!canStop)
                    .accessibilityLabel("Stop turn").help("Stop this turn (Command-Period)")
                }
                if view.question == nil, view.turn == nil || draft.hasContent {
                    Button(action: send) {
                        Image(systemName: "arrow.up").font(.system(size: 16, weight: .semibold))
                            .foregroundStyle(Color(nsColor: .textBackgroundColor))
                            .frame(width: 30, height: 30)
                            .background(Color(nsColor: .labelColor), in: .circle)
                    }
                    .accessibilityLabel(view.turn == nil ? "Send" : "Queue")
                    .buttonStyle(.plain).disabled(!canSend)
                    .keyboardShortcut(.return, modifiers: .command)
                    .help(view.turn == nil ? "Send (Return)" : "Queue after this turn")
                }
            }
        }
    }

    private var attachments: some View {
        ScrollView(.horizontal) {
            HStack {
                ForEach(draft.attachments.indices, id: \.self) { index in
                    let file = draft.attachments[index]
                    HStack {
                        Label(file.name, systemImage: "photo").lineLimit(1)
                        Button("Remove", systemImage: "xmark.circle.fill") {
                            draft.attachments.remove(at: index)
                        }.labelStyle(.iconOnly).buttonStyle(.plain)
                    }
                    .font(.callout).padding(8).background(.quaternary, in: .capsule)
                    .disabled(draft.pending != nil || draft.busy)
                }
            }
        }
    }

    private var recovery: some View {
        VStack(alignment: .leading, spacing: 7) {
            let problem = writable ? draft.restriction(in: view) : "Wait for the original chapter to reconnect."
            if draft.needsControl {
                Text(problem ?? "Another client has control.")
                HStack {
                    Button("Keep Editing") { Task { await draft.edit() } }
                    if problem == nil {
                        Button("Take Control and Send", action: confirm)
                    }
                }
            } else {
                if draft.canRetry {
                    Text(problem ?? "No receipt yet. Retry uses the same message ID.").textSelection(.enabled)
                } else {
                    Text(draft.notice ?? "Delivery is unconfirmed.").textSelection(.enabled)
                }
                HStack {
                    Button("Check Status") { Task { await draft.check(via: book.daemon) } }
                    if draft.canRetry, problem == nil {
                        Button("Retry", action: confirm)
                    }
                    Button("Edit…") { editingUnconfirmed = true }
                }
            }
        }.font(.callout)
    }

    private func confirm() {
        Task {
            guard writable, let current = page.view else { return }
            await draft.confirm(current, via: book.daemon)
        }
    }

    private func send() {
        guard canSend else { return }
        Task {
            guard canSend else { return }
            await draft.send(view, via: book.daemon)
            if book.page === page, page.view?.question == nil {
                focus = .message
            }
        }
    }

    private func stop(takeControl: Bool) {
        guard canStop else { return }
        stopping = true
        Task {
            defer { stopping = false }
            do {
                try await book.daemon.stop(view, takeControl: takeControl)
            } catch DaemonError.refused(409, "not_controller", _, _) where !takeControl {
                if view.turn == page.view?.turn {
                    stopTarget = view.turn
                    confirmStop = true
                }
            } catch {
                draft.notice = "Check this turn. \(error.localizedDescription)"
            }
        }
    }
}
