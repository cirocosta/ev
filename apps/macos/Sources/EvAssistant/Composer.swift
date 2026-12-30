import AssistantKit
import EvKit
import EvVoice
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
    var workspace: Workspace?
    @Environment(\.appearsActive) private var active
    @Environment(\.accessibilityReduceMotion) private var reduce
    @Environment(VoiceController.self) private var voice
    @State private var insertion = DraftInsertion()
    @State private var hoveringMic = false
    @State private var choosingImage = false
    @State private var editingUnconfirmed = false
    @State private var confirmStop = false
    @State private var stopTarget: String?
    @State private var stopping = false

    private var writable: Bool {
        book.page === page && book.writable && page.view?.lineage == view.lineage
    }

    private var canSend: Bool {
        writable && !page.changingModel && !voice.busy && page.view?.question == nil && draft.pending == nil
            && !draft.busy && !draft.uploading && draft.hasContent
    }

    private var canStop: Bool {
        writable && !voice.dictating && !stopping && !draft.busy && view.turn != nil && page.view?.turn == view.turn
    }

    private var canDictate: Bool {
        writable && !voice.busy && !view.closed && !draft.busy && draft.pending == nil
    }

    private var canJoin: Bool {
        canDictate && !draft.hasContent && !draft.uploading && view.turn == nil && view.question == nil
    }

    private var voiceContext: VoiceController.Context {
        let room = LocalRoom(daemon: book.daemon, target: page.target)
        #if DEBUG
            let playback = RoomDemo.isOn
        #else
            let playback = false
        #endif
        return .init(
            page: page.id, draft: draft, link: room, check: { try await room.check() },
            insert: { [draft, insertion] in insertion.insert($0, into: draft.text) },
            valid: { [book, page, expected = view.lineage] in
                book.page === page && book.writable && page.view?.lineage == expected
                    && page.view?.closed == false && !page.draft.busy && page.draft.pending == nil
            },
            foreground: { NSApp.isActive || playback },
            record: { [weak page] in page?.view?.caption($0) ?? .pending },
        )
    }

    private func join() {
        guard canJoin else { return }
        workspace?.returnToChat()
        voice.join(voiceContext)
    }

    private func dictate() {
        guard canDictate else { return }
        workspace?.returnToChat()
        voice.dictate(voiceContext)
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
            if !draft.attachments.isEmpty || !draft.references.isEmpty {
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
            input
        }
        .padding(.horizontal, 13).padding(.vertical, 10)
        .background {
            let surface = RoundedRectangle(cornerRadius: 15)
            surface.fill(.background)
                .shadow(color: .black.opacity(0.065), radius: 13, y: 3)
                .overlay(surface.strokeBorder(.separator.opacity(0.65)))
        }
        .focusedSceneValue(\.stopTurn, stopCommand)
        .focusedSceneValue(\.voiceActions, voiceActions)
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
}

extension Composer {
    private var voiceActions: VoiceActions {
        VoiceActions(canDictate: canDictate, canJoin: canJoin, dictate: dictate, join: join)
    }

    @ViewBuilder private var input: some View {
        if let notice = voice.notice {
            HStack {
                Text(notice).textSelection(.enabled)
                Spacer(minLength: 0)
                Button("Dismiss", systemImage: "xmark") { voice.notice = nil }
                    .labelStyle(.iconOnly)
            }.font(.callout)
        }
        ZStack {
            if voice.live {
                VoiceBar(voice: voice).transition(swap)
            } else {
                // Keep the text view, selection and held button alive until
                // mouse-up. On a multi-line draft cover only its control row.
                field
                    .accessibilityHidden(voice.dictating)
                    .overlay(alignment: .bottom) {
                        ZStack {
                            if voice.dictating, workspace?.browsing != true {
                                DictationBar(voice: voice)
                                    .frame(height: 30).background(.background)
                                    .transition(.opacity)
                            }
                        }
                        .animation(.easeOut(duration: 0.11), value: voice.dictating)
                    }
                    .transition(swap)
            }
        }
        .animation(.easeOut(duration: 0.16), value: voice.live)
        .onChange(of: voice.dictating) { _, recording in
            if !recording, active, view.question == nil, workspace?.browsing != true {
                focus = .message
            }
        }
        .onChange(of: voice.live) { previous, live in
            if previous, !live, active, view.question == nil, workspace?.browsing != true {
                focus = .message
                AccessibilityNotification.Announcement(voice.notice ?? "Live Voice ended").post()
            }
        }
    }

    private var swap: AnyTransition {
        let appear = reduce ? AnyTransition.opacity : .opacity.combined(with: .offset(y: 3))
        return .asymmetric(
            insertion: appear.animation(.easeOut(duration: 0.14).delay(0.065)),
            removal: .opacity.animation(.easeOut(duration: 0.08)),
        )
    }

    private var field: some View {
        ComposerLayout {
            Button("Attach Image", systemImage: "plus") { choosingImage = true }
                .buttonStyle(.plain).labelStyle(.iconOnly).font(.system(size: 18))
                .frame(width: 24, height: 30)
                .keyboardShortcut("u")
                .help("Attach a PNG, JPEG or GIF to this chapter")
                .disabled(!writable || voice.busy || draft.pending != nil || draft.busy || draft.availableSlots == 0)
            // Match NSTextView's five-point line fragment padding. The
            // zero-width space gives a trailing newline its own line.
            Text(ComposerSizing.prefix(draft.text) + "\u{200B}")
                .lineLimit(1 ... ComposerSizing.lineLimit)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 5)
                .hidden()
                .overlay {
                    DraftEditor(text: $draft.text, title: book.recipient, insertion: insertion, attach: paste) {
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
                        Text("Message \(book.recipient)").foregroundStyle(.placeholder)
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
        HStack(spacing: 8) {
            if draft.busy {
                ProgressView().controlSize(.small).frame(width: 30, height: 30)
            } else {
                MicButton(voice: voice, start: dictate)
                    .frame(width: 30, height: 30)
                    .background(.primary.opacity(hoveringMic && canDictate ? 0.07 : 0), in: .rect(cornerRadius: 9))
                    .onHover { hoveringMic = $0 }
                    .disabled(!canDictate && !voice.dictating)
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
                    if !draft.hasContent, draft.pending == nil {
                        Button(action: join) { actionIcon("waveform") }
                            .accessibilityLabel("Start Live Voice")
                            .buttonStyle(.plain).disabled(!canJoin)
                            .help("Start Live Voice (⌃⌘V)")
                    } else {
                        Button(action: send) { actionIcon("arrow.up") }
                            .accessibilityLabel(view.turn == nil ? "Send" : "Queue")
                            .buttonStyle(.plain).disabled(!canSend)
                            .keyboardShortcut(.return, modifiers: .command)
                            .help(view.turn == nil ? "Send (Return)" : "Queue after this turn")
                    }
                }
            }
        }
    }

    private func actionIcon(_ name: String) -> some View {
        Image(systemName: name)
            .font(.system(size: 16, weight: .semibold))
            .foregroundStyle(Color(nsColor: .textBackgroundColor))
            .frame(width: 30, height: 30)
            .background(Color(nsColor: .labelColor), in: .rect(cornerRadius: 9))
    }

    private var attachments: some View {
        ScrollView(.horizontal) {
            HStack {
                ForEach(draft.references, id: \.self) { reference in
                    HStack(spacing: 5) {
                        Button {
                            workspace?.preview(reference, for: WorkspaceKey(view))
                        } label: {
                            let symbol = FileLabel.symbol(reference.path)
                            Image(systemName: symbol.0).foregroundStyle(Color(nsColor: symbol.1))
                            Text(verbatim: (reference.location as NSString).lastPathComponent)
                                .lineLimit(1).truncationMode(.middle)
                        }
                        .buttonStyle(.plain).frame(maxWidth: 230)
                        .accessibilityLabel("Preview \(reference.location)").help(reference.location)
                        Button("Remove", systemImage: "xmark.circle.fill") {
                            draft.remove(reference)
                        }.labelStyle(.iconOnly).buttonStyle(.plain)
                            .accessibilityLabel("Remove \(reference.location)")
                            .disabled(draft.pending != nil || draft.busy)
                    }
                    .font(.callout)
                    .padding(.horizontal, 8).padding(.vertical, 5)
                    .background(.quaternary, in: .rect(cornerRadius: 8))
                }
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

/// Keep a complete paragraph beyond the hidden view's line limit.
/// Only the sizing view uses this prefix. The editable draft stays whole.
enum ComposerSizing {
    static let lineLimit = 10

    static func prefix(_ text: String) -> String {
        let bytes = text.utf8
        let count = bytes.count
        guard count > 4096 else { return text }
        var lines = 0
        var index = bytes.startIndex
        var lineStart = index
        for _ in 0 ..< min(16384, count) {
            let byte = bytes[index]
            bytes.formIndex(after: &index)
            guard byte == 10 else { continue }
            lines += 1
            // In right-to-left layouts SwiftUI can measure a run of empty
            // paragraphs one line shorter when the following text is absent.
            if lines > lineLimit, text[lineStart ..< index].contains(where: { !$0.isNewline }) {
                return String(text[..<index])
            }
            lineStart = index
        }
        return text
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
