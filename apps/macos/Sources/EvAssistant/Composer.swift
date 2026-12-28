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
    @State private var insertion = DraftInsertion()
    @State private var choosingImage = false
    @State private var editingUnconfirmed = false
    @State private var confirmStop = false
    @State private var stopTarget: String?
    @State private var stopping = false

    private var writable: Bool {
        book.page === page && book.writable && page.view?.lineage == view.lineage
    }

    private var canSend: Bool {
        writable && page.view?.question == nil && draft.pending == nil
            && !draft.busy && !draft.uploading && draft.hasContent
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
        .background {
            let surface = RoundedRectangle(cornerRadius: 15)
            surface.fill(.background)
                .shadow(color: .black.opacity(0.065), radius: 13, y: 3)
                .overlay(surface.strokeBorder(.separator.opacity(0.65)))
        }
        .focusedSceneValue(\.stopTurn, stopCommand)
        .fileImporter(
            isPresented: $choosingImage, allowedContentTypes: [.jpeg, .png, .gif], allowsMultipleSelection: true,
        ) { result in
            guard writable else { return }
            switch result {
            case let .success(files): draft.attach(files.map(ImageSource.file), via: book.daemon)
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
        ComposerLayout {
            Button("Attach Image", systemImage: "plus") { choosingImage = true }
                .buttonStyle(.plain).labelStyle(.iconOnly).font(.system(size: 18))
                .frame(width: 24, height: 30)
                .keyboardShortcut("u")
                .help("Attach a PNG, JPEG or GIF to this chapter")
                .disabled(!writable || draft.pending != nil || draft.busy || draft.availableSlots == 0)
            // Match NSTextView's five-point line fragment padding. The
            // zero-width space gives a trailing newline its own line.
            Text(draft.text + "\u{200B}")
                .lineLimit(1 ... 10)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 5)
                .hidden()
                .overlay {
                    DraftEditor(text: $draft.text, title: book.title, insertion: insertion, attach: paste) {
                        if writable, view.question != nil {
                            focus = .answer(0)
                        } else {
                            send()
                        }
                    }
                    .focused($focus, equals: .message)
                    .disabled(draft.pending != nil || draft.busy || view.closed)
                }
                .overlay(alignment: .leading) {
                    if draft.text.isEmpty {
                        Text("Message \(book.title)").foregroundStyle(.placeholder)
                            .padding(.leading, 5)
                            .allowsHitTesting(false)
                            .accessibilityHidden(true)
                    }
                }
                .font(.system(size: 15))
                .lineSpacing(3)
            actions
        }
        .fixedSize(horizontal: false, vertical: true)
    }

    private var actions: some View {
        HStack(spacing: 10) {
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
                if draft.uploading {
                    ProgressView().controlSize(.small).frame(width: 30, height: 30)
                        .accessibilityLabel("Attaching images")
                } else if view.question == nil, view.turn == nil || draft.hasContent {
                    Button(action: send) {
                        Image(systemName: "arrow.up").font(.system(size: 16, weight: .semibold))
                            .foregroundStyle(Color(nsColor: .textBackgroundColor))
                            .frame(width: 30, height: 30)
                            .background(Color(nsColor: .labelColor), in: .rect(cornerRadius: 9))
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
                ForEach(draft.attachments.enumerated(), id: \.offset) { index, file in
                    HStack {
                        DraftThumbnail(file: file, target: draft.target, daemon: book.daemon)
                            .id(file.ref)
                        Text(file.name).lineLimit(1).truncationMode(.middle)
                            .frame(maxWidth: 138).help(file.name)
                        Button("Remove", systemImage: "xmark.circle.fill") {
                            draft.remove(file, at: index)
                        }.labelStyle(.iconOnly).buttonStyle(.plain)
                            .accessibilityLabel("Remove \(file.name)")
                    }
                    .font(.callout).padding(6).padding(.trailing, 3)
                    .background(.quaternary, in: .rect(cornerRadius: 10))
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

    private func paste(_ images: ImagePaste) {
        guard writable else {
            draft.notice = "Reconnect to the current chapter before attaching a screenshot."
            return
        }
        draft.paste(count: images.items.count, via: book.daemon, read: images.data)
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

/// Move the controls, keeping the same field editor and selection.
/// Always test wrapping at the compact width. The full-width draft can
/// fit on one line again after the buttons move out of its way.
private struct ComposerLayout: Layout {
    private let gap: CGFloat = 10

    private struct Placement {
        let field: CGRect
        let height: CGFloat
    }

    private func placement(width: CGFloat, views: Subviews) -> Placement {
        let leading = views[0].sizeThatFits(.unspecified)
        let trailing = views[2].sizeThatFits(.unspecified)
        let controls = max(leading.height, trailing.height)
        let compact = max(1, width - leading.width - trailing.width - 2 * gap)
        let line = views[1].sizeThatFits(.init(width: compact, height: nil))
        if line.height <= controls {
            let field = CGRect(
                x: leading.width + gap, y: (controls - line.height) / 2,
                width: compact, height: line.height,
            )
            return Placement(field: field, height: controls)
        }
        let available = max(1, width - 6)
        let expanded = views[1].sizeThatFits(.init(width: available, height: nil))
        let field = CGRect(x: 3, y: 3, width: available, height: expanded.height)
        return Placement(field: field, height: field.maxY + gap + controls)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache _: inout ()) -> CGSize {
        let width = proposal.width.flatMap { $0.isFinite ? $0 : nil } ?? 750
        return CGSize(width: width, height: placement(width: width, views: subviews).height)
    }

    func placeSubviews(in bounds: CGRect, proposal _: ProposedViewSize, subviews: Subviews, cache _: inout ()) {
        let rect = placement(width: bounds.width, views: subviews).field
        subviews[0].place(at: CGPoint(x: bounds.minX, y: bounds.maxY), anchor: .bottomLeading, proposal: .unspecified)
        subviews[1].place(
            at: CGPoint(x: bounds.minX + rect.minX, y: bounds.minY + rect.minY),
            proposal: .init(rect.size),
        )
        subviews[2].place(at: CGPoint(x: bounds.maxX, y: bounds.maxY), anchor: .bottomTrailing, proposal: .unspecified)
    }
}

private struct DraftThumbnail: View {
    let file: Attachment
    let target: Target
    let daemon: Daemon
    @State private var image: CGImage?

    var body: some View {
        Color.clear.frame(width: 42, height: 36)
            .overlay {
                if let image {
                    Image(decorative: image, scale: 2).resizable().scaledToFill()
                } else {
                    Image(systemName: "photo").foregroundStyle(.secondary)
                }
            }
            .clipShape(.rect(cornerRadius: 5))
            .accessibilityHidden(true)
            .task {
                if image == nil {
                    image = try? await daemon.thumbnail(file, in: target)
                }
            }
    }
}
