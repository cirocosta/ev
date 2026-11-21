import EvKit
import ImageIO
import PhotosUI
import SwiftUI

struct SessionView: View {
    @State private var model: SessionModel
    @State private var draft = ""
    @State private var answering: Question?
    @State private var atBottom = true
    @State private var position = ScrollPosition(edge: .bottom)

    init(client: EvClient, id: String, initial: SessionInfo?) {
        _model = State(initialValue: SessionModel(client: client, id: id, info: initial))
    }

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 14) {
                ForEach(model.blocks) { block in
                    switch block {
                    case let .item(item):
                        FeedRow(item: item, model: model)
                    case let .tools(_, tools):
                        ToolGroupRow(tools: tools)
                    }
                }
                LiveTail(model: model)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
        }
        .scrollPosition($position)
        .defaultScrollAnchor(.bottom, for: .sizeChanges)
        .scrollEdgeEffectStyle(.soft, for: .top)
        .onScrollGeometryChange(for: Bool.self) { g in
            // within a short reach of the end counts as following along.
            g.visibleRect.maxY >= g.contentSize.height - 60
        } action: { _, near in
            atBottom = near
        }
        .scrollDismissesKeyboard(.interactively)
        .onChange(of: model.replayed) {
            // lazy rows settle their heights over a few layout passes after
            // a long replay; follow the end until they have.
            Task { @MainActor in
                for _ in 0 ..< 4 {
                    position.scrollTo(edge: .bottom)
                    try? await Task.sleep(for: .milliseconds(120))
                }
            }
        }
        .onChange(of: model.state.itemCount) {
            if atBottom {
                withAnimation(.smooth) { position.scrollTo(edge: .bottom) }
            }
        }
        .onChange(of: model.streamRevision) {
            if atBottom {
                position.scrollTo(edge: .bottom)
            }
        }
        .overlay(alignment: .bottomTrailing) {
            if !atBottom, model.replayed {
                Button("Scroll to the end", systemImage: "arrow.down") {
                    withAnimation(.smooth) { position.scrollTo(edge: .bottom) }
                }
                .labelStyle(.iconOnly)
                .font(.body.weight(.semibold))
                .buttonStyle(.glass)
                .buttonBorderShape(.circle)
                .controlSize(.large)
                .padding(16)
                .transition(.scale.combined(with: .opacity))
            }
        }
        .animation(.smooth, value: atBottom)
        .safeAreaBar(edge: .bottom, spacing: 0) {
            VStack(spacing: 8) {
                if model.caughtUp, let q = model.state.pendingQuestion {
                    AttentionBanner(
                        text: q.questions.first?.question ?? "The model has a question",
                        symbol: "questionmark.bubble.fill"
                    ) {
                        answering = q
                    }
                    .transition(.move(edge: .bottom).combined(with: .opacity))
                }
                if let error = model.error {
                    Label(error, systemImage: "exclamationmark.triangle.fill")
                        .font(.caption)
                        .foregroundStyle(.red)
                        .padding(.horizontal, 12)
                        .onTapGesture { model.error = nil }
                }
                ForEach(model.outgoing.filter { $0.failure != nil }) { item in
                    UnsentRow(item: item, retry: { model.retry(item) }, edit: {
                        if let taken = model.takeBack(item) {
                            draft = draft.isEmpty ? taken.text : taken.text + "\n\n" + draft
                        }
                    })
                    .transition(.move(edge: .bottom).combined(with: .opacity))
                }
                Composer(model: model, draft: $draft)
            }
            .padding(.horizontal, 12)
            .padding(.bottom, 8)
            .animation(.smooth, value: model.state.pendingQuestion?.id)
        }
        .navigationTitle(model.title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                VStack(spacing: 0) {
                    Text(model.title).font(.headline).lineLimit(1)
                    ConnectionLine(model: model)
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                SessionMenu(model: model)
            }
        }
        .sheet(item: $answering) { q in
            QuestionSheet(question: q, model: model)
        }
        .sensoryFeedback(.warning, trigger: model.attentionTick)
        .task { await model.follow() }
    }
}

extension Question: @retroactive Identifiable {}

/// What the turn is doing now: the text streaming in, or the activity.
struct LiveTail: View {
    let model: SessionModel

    var body: some View {
        let t = model.state
        if !model.streamedText.isEmpty {
            MarkdownText(source: model.streamedText + " ▍")
                .transition(.opacity)
        } else if t.isRunning, t.pendingApproval == nil, t.pendingQuestion == nil, !t.toolRuns {
            HStack(spacing: 6) {
                ProgressView().controlSize(.mini)
                let activity = t.activity.isEmpty ? "Working" : t.activity.sentenceCased
                if let started = t.startedAt {
                    // only this line redraws each second.
                    TimelineView(.periodic(from: .now, by: 1)) { context in
                        Text("\(activity) · \(TurnEndRow.duration(context.date.timeIntervalSince(started)))")
                            .monospacedDigit()
                    }
                } else {
                    Text(activity)
                }
            }
            .font(.footnote)
            .foregroundStyle(.secondary)
            .transition(.opacity)
        }
    }
}

struct ConnectionLine: View {
    let model: SessionModel

    var body: some View {
        HStack(spacing: 4) {
            switch model.connection {
            case .live:
                StatusGlyph(status: model.state.pendingQuestion != nil ? "question"
                    : model.state.pendingApproval != nil ? "approval"
                    : model.state.isRunning ? "running" : "idle")
                    .scaleEffect(0.7)
                Text(detail)
            case .connecting:
                Text("Connecting")
            case .reconnecting:
                Image(systemName: "wifi.exclamationmark")
                Text("Reconnecting")
            case let .failed(message):
                Image(systemName: "exclamationmark.triangle")
                Text(message)
            }
        }
        .font(.caption2)
        .foregroundStyle(.secondary)
        .lineLimit(1)
        // the session's state for UI tests and VoiceOver: what it does now
        // and how many turns ended, which lazy feed rows cannot tell.
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("session-state")
        .accessibilityValue("\(state) \(model.state.endedTurns)")
    }

    private var state: String {
        let t = model.state
        if t.pendingApproval != nil {
            return "approval"
        }
        if t.pendingQuestion != nil {
            return "question"
        }
        return t.isRunning ? "running" : "idle"
    }

    private var detail: String {
        guard let info = model.info else { return "" }
        return [info.place, info.model].filter { !$0.isEmpty }.joined(separator: " · ")
    }
}

struct AttentionBanner: View {
    let text: String
    let symbol: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                Image(systemName: symbol)
                    .foregroundStyle(.orange)
                    .symbolEffect(.bounce, options: .repeat(.periodic(delay: 3)))
                Text(inlineMarkdown(text))
                    .font(.subheadline.weight(.medium))
                    .lineLimit(2)
                    .multilineTextAlignment(.leading)
                Spacer()
                Text("Answer").font(.subheadline.weight(.semibold))
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 12)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.tint(.orange.opacity(0.15)).interactive(), in: .rect(cornerRadius: 20))
    }
}

struct Composer: View {
    let model: SessionModel
    @Binding var draft: String
    @FocusState private var focused: Bool
    @State private var photos: [PhotosPickerItem] = []
    @State private var attachments: [Attachment] = []
    @State private var uploading = false
    @State private var sent = 0

    var body: some View {
        let running = model.state.isRunning
        VStack(alignment: .leading, spacing: 8) {
            if !attachments.isEmpty || uploading {
                HStack {
                    ForEach(attachments, id: \.ref) { a in
                        Label(a.name.isEmpty ? "image" : a.name, systemImage: "photo")
                            .font(.caption)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                            .background(.quaternary, in: .capsule)
                    }
                    if uploading {
                        ProgressView().controlSize(.small)
                    }
                    Spacer()
                    Button("Clear", systemImage: "xmark.circle.fill") { attachments = [] }
                        .labelStyle(.iconOnly)
                        .foregroundStyle(.secondary)
                }
                .padding(.horizontal, 6)
            }
            GlassEffectContainer(spacing: 10) {
                HStack(alignment: .bottom, spacing: 10) {
                    PhotosPicker(
                        selection: $photos,
                        maxSelectionCount: max(1, 8 - attachments.count),
                        matching: .images
                    ) {
                        Image(systemName: "plus")
                            .font(.body.weight(.semibold))
                            .frame(width: 44, height: 44)
                    }
                    .glassEffect(.regular.interactive(), in: .circle)
                    .disabled(uploading || attachments.count >= 8)
                    .accessibilityLabel("Attach images")

                    TextField(running ? "Steer or queue a message" : "Message", text: $draft, axis: .vertical)
                        .lineLimit(1 ... 6)
                        .focused($focused)
                        .accessibilityIdentifier("composer")
                        .padding(.horizontal, 16)
                        .padding(.vertical, 12)
                        .frame(minHeight: 44)
                        .glassEffect(.regular, in: .rect(cornerRadius: 22))

                    if running, draft.isEmpty, attachments.isEmpty {
                        Button {
                            Task { await model.interrupt() }
                        } label: {
                            Image(systemName: "stop.fill")
                                .font(.body.weight(.bold))
                                .foregroundStyle(.white)
                                .frame(width: 44, height: 44)
                        }
                        .glassEffect(.regular.tint(.red).interactive(), in: .circle)
                        .accessibilityLabel("Stop")
                        .transition(.scale.combined(with: .opacity))
                    } else {
                        sendButton(running: running)
                            .transition(.scale.combined(with: .opacity))
                    }
                }
            }
            .animation(.snappy, value: running)
            .animation(.snappy, value: draft.isEmpty)
        }
        .sensoryFeedback(.impact(weight: .light), trigger: sent)
        .onChange(of: photos) { _, items in
            guard !items.isEmpty else { return }
            Task { await upload(items) }
        }
    }

    @ViewBuilder
    private func sendButton(running: Bool) -> some View {
        let label = Image(systemName: "arrow.up")
            .font(.body.weight(.bold))
            .foregroundStyle(.white)
            .frame(width: 44, height: 44)
        if running {
            // during a turn, a tap steers; a long press offers the queue.
            Menu {
                Button("Steer now", systemImage: "arrow.uturn.right") { submit(.steer) }
                Button("Queue for after this turn", systemImage: "text.badge.plus") { submit(.queue) }
            } label: {
                label
            } primaryAction: {
                submit(.steer)
            }
            .glassEffect(.regular.tint(.accentColor).interactive(), in: .circle)
            // images still uploading would miss this message.
            .disabled(uploading)
            .accessibilityLabel("Send")
        } else {
            let empty = draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && attachments.isEmpty
            Button { submit(.queue) } label: { label }
                .glassEffect(.regular.tint(empty ? .gray.opacity(0.5) : .accentColor).interactive(), in: .circle)
                .disabled(empty || uploading)
                .accessibilityLabel("Send")
        }
    }

    private func submit(_ mode: Command.InputMode) {
        let text = draft
        let images = attachments
        draft = ""
        attachments = []
        sent += 1
        model.send(text, mode: mode, attachments: images)
    }

    private func upload(_ items: [PhotosPickerItem]) async {
        guard !uploading else { return }
        uploading = true
        defer {
            uploading = false
            photos = []
        }
        // the server takes eight images per message, across the draft.
        for (i, item) in items.prefix(max(0, 8 - attachments.count)).enumerated() {
            guard let data = try? await item.loadTransferable(type: Data.self) else { continue }
            let (bytes, mime) = Self.normalize(data)
            if let a = await model.upload(bytes, mime: mime, name: "photo-\(i + 1)") {
                attachments.append(a)
            }
        }
    }

    /// The server takes PNG, JPEG, or GIF; photos are often HEIC.
    static func normalize(_ data: Data) -> (Data, String) {
        if data.starts(with: [0x89, 0x50, 0x4E, 0x47]) {
            return (data, "image/png")
        }
        if data.starts(with: [0xFF, 0xD8]) {
            return (data, "image/jpeg")
        }
        if data.starts(with: [0x47, 0x49, 0x46]) {
            return (data, "image/gif")
        }
        // decode straight to at most 4096 pixels a side, well inside the
        // server's 8192 limit; drawing through UIKit would size in points
        // and triple a photo's pixels on a 3x screen.
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 4096,
        ]
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let cgImage = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
        else { return (data, "application/octet-stream") }
        let resized = UIImage(cgImage: cgImage)
        return (resized.jpegData(compressionQuality: 0.85) ?? data, "image/jpeg")
    }
}

struct SessionMenu: View {
    let model: SessionModel

    var body: some View {
        Menu {
            if let info = model.info {
                Section {
                    Label(info.cwd, systemImage: "folder")
                    Label(
                        [info.provider, info.model, info.effort].filter { !$0.isEmpty }.joined(separator: " · "),
                        systemImage: "cpu"
                    )
                    Label(
                        info.permissions.isEmpty ? "permissions unknown" : info.permissions,
                        systemImage: "lock.shield"
                    )
                    if !info.controller.isEmpty {
                        Label("Controlled by \(info.controller)", systemImage: "hand.point.up.left")
                    }
                }
            }
            Button("Copy session ID", systemImage: "doc.on.doc") {
                UIPasteboard.general.string = model.id
            }
            if model.state.isRunning {
                Button("Interrupt turn", systemImage: "stop.circle", role: .destructive) {
                    Task { await model.interrupt() }
                }
            }
        } label: {
            Image(systemName: "ellipsis")
        }
    }
}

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
                        .foregroundStyle(.red)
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

/// A message the server did not acknowledge: retry keeps its input id,
/// so a send that did land is not run twice.
struct UnsentRow: View {
    let item: SessionModel.Outgoing
    let retry: () -> Void
    let edit: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "exclamationmark.circle.fill")
                .foregroundStyle(.red)
            VStack(alignment: .leading, spacing: 1) {
                Text("Not sent")
                    .font(.footnote.weight(.semibold))
                Text(item.text)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            Button("Edit", action: edit)
                .buttonStyle(.borderless)
            Button("Retry", action: retry)
                .buttonStyle(.borderless)
                .fontWeight(.semibold)
        }
        .font(.footnote)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .glassEffect(.regular, in: .rect(cornerRadius: 18))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Not sent: \(item.text)")
    }
}
