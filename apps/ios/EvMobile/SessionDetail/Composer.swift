import EvKit
import PhotosUI
import SwiftUI

struct Composer: View {
    let model: SessionModel
    /// Starts a conversation by voice; nil where there is none to start.
    let startLive: () -> Void
    /// The conversation by voice: while it runs, its controls join the
    /// card's row and the field stays open for typing.
    let live: LiveVoice
    @Binding var draft: String
    @FocusState private var focused: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.verticalSizeClass) private var heightClass
    @State private var photos: [PhotosPickerItem] = []
    @State private var picking = false
    /// What the words being written are for, when not a message.
    @State private var aim: Aim?

    enum Aim {
        case goal
    }

    /// The draft's images; the session view owns them, so a refused
    /// message can hand its own back with its text.
    @Binding var attachments: [Attachment]
    /// Images on their way, picked or pasted: their places in the draft
    /// are held from the moment they are asked for. The bar owns the
    /// count, as Edit on a refused message must wait for them too.
    @Binding var pending: Int
    /// Whether the field has the keyboard, for the bar to make room.
    @Binding var typing: Bool
    /// Opens the question waiting, where the bar has no room to show it
    /// while the keyboard is up; nil when it shows it, or none waits.
    var answer: (() -> Void)?
    private var uploading: Bool {
        pending > 0
    }

    @State private var sent = 0
    @State private var stops = 0
    /// Small previews of uploaded images, by blob ref, for the draft.
    @State private var previews: [String: UIImage] = [:]
    /// The images of the message sent last, which a refusal gives back.
    @State private var restorable: Set<String> = []
    /// During a turn: reach the model at its next step, or wait for the
    /// turn to end.
    @State private var mode: Command.InputMode = .steer

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            // above the card, unless held sideways: then in its row.
            if offersMode, !sideways {
                sendMode
                    .transition(.rise(reduced: reduceMotion))
            }
            if !attachments.isEmpty || uploading {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(attachments, id: \.ref) { a in
                            Thumbnail(image: previews[a.ref]) {
                                attachments.removeAll { $0.ref == a.ref }
                            }
                        }
                        ForEach(0 ..< pending, id: \.self) { _ in
                            ProgressView()
                                .frame(width: 52, height: 52)
                                .background(Theme.fill, in: .rect(cornerRadius: Radius.card))
                        }
                    }
                    .padding(.horizontal, 6)
                    .padding(.top, 6)
                }
                .transition(.rise(reduced: reduceMotion))
            }
            // held sideways with the keyboard up the line steps aside: the
            // flag of Set Goal, or the placeholder, still says what it is.
            if aim == .goal || model.state.planning, !sideways {
                purpose
                    .transition(.rise(reduced: reduceMotion))
            }
            card(state: model.state)
        }
        .onChange(of: focused) { _, now in typing = now }
        .animation(Motion.toggle(reduceMotion), value: aim)
        .animation(Motion.toggle(reduceMotion), value: model.state.planning)
        .sensoryFeedback(.impact(weight: .light), trigger: sent)
        // stopping is consequential, so it feels heavier than sending.
        .sensoryFeedback(.impact(weight: .heavy), trigger: stops)
        .onChange(of: attachments) { _, now in
            previews = Self.kept(previews, current: now.map(\.ref), restorable: restorable)
        }
        .onChange(of: photos) { _, items in
            guard !items.isEmpty else { return }
            photos = []
            Task { await add(items.map { item in { try? await item.loadTransferable(type: Data.self) } }) }
        }
    }

    /// When words sent during a turn arrive. Two small segments, except at
    /// accessibility sizes, where a segment cannot hold its words: a menu
    /// then, which says the choice in full.
    /// The plus: what a message or the page can take.
    private var adding: some View {
        // one way in to everything a message or the page can take:
        // pictures now, a conversation by voice, and what comes later.
        // the card stays a field and a microphone.
        Menu {
            Button("Photos", systemImage: "photo.on.rectangle") { picking = true }
                .disabled(room == 0)
            // a conversation by voice starts from an empty field, and
            // not while the other microphone listens.
            Button("Live Voice", systemImage: "waveform", action: startLive)
                .disabled(voice || Dictation.shared.owner != nil || !draft.isEmpty)
            Divider()
            // what is written next is not a message but what the
            // session works toward, turn after turn, until it is done.
            if aim == .goal {
                Button("Cancel Goal", systemImage: "xmark") { aim = nil }
            } else {
                Button("Goal", systemImage: "flag") {
                    aim = .goal
                    focused = true
                }
                .disabled(model.state.goal.map { $0.status != .done } ?? false)
            }
            // the model drafts a plan and changes nothing until asked.
            Toggle("Plan Mode", systemImage: "list.bullet.clipboard", isOn: Binding(
                get: { model.state.planning },
                set: { on in Task { await model.plan(on) } }
            ))
        } label: {
            Image(systemName: "plus")
                .font(.system(size: 17, weight: .medium))
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        // the accent is send's; this is neutral.
        .tint(Theme.inkDim)
        .accessibilityLabel("Add")
        .photosPicker(
            isPresented: $picking, selection: $photos,
            maxSelectionCount: max(1, room), matching: .images
        )
    }

    /// What the next words are for, when not an ordinary message: said in a
    /// line above the field, with the way back.
    private var purpose: some View {
        let goal = aim == .goal
        // at accessibility sizes the words take their lines and the way
        // back goes under them, rather than shrink the words to a few
        // letters beside it.
        let large = typeSize.isAccessibilitySize && heightClass != .compact
        let line = large
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
            : AnyLayout(HStackLayout(spacing: Space.item))
        return line {
            HStack(alignment: .firstTextBaseline, spacing: Space.item) {
                Image(systemName: goal ? "flag" : "list.bullet.clipboard")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.tint)
                Text(goal ? "Goal: it keeps working until this is done" :
                    "Plan mode: it drafts a plan and changes nothing")
                    .font(.meta)
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(1)
                    .minimumScaleFactor(large ? 1 : 0.85)
            }
            if !large {
                Spacer(minLength: 0)
            }
            Button {
                if goal {
                    aim = nil
                } else {
                    Task { await model.plan(false) }
                }
            } label: {
                Text(goal ? "Cancel" : "Turn Off")
            }
            .font(.meta.weight(.semibold))
            .buttonStyle(.borderless)
            // small words, a full finger's target: it reaches past the
            // line without moving what is around it.
            .padding(.vertical, 15)
            .padding(.leading, large ? 0 : Space.item)
            .contentShape(.rect)
            // under the words, it takes some room of its own.
            .padding(.vertical, large ? -4 : -15)
        }
        .padding(.horizontal, Space.card)
    }

    /// At rest, one line: nothing typed, nothing attached, and the field
    /// not in use. It opens when it is.
    private var compact: Bool {
        !focused && draft.isEmpty && attachments.isEmpty && !uploading && aim == nil
    }

    /// A conversation by voice runs. The composer reads only this of the
    /// room: what the room does meanwhile redraws its own controls.
    private var voice: Bool {
        live.isOn
    }

    private func card(state: SessionModel.State) -> some View {
        let running = state.isRunning
        let target = SessionModel.InputTarget(mode, runningTurn: state.runningTurn)
        return ComposerCard(
            placeholder: placeholder(running: running), text: $draft, focused: $focused, lines: 1 ... 6,
            // held sideways at accessibility sizes even one line over the
            // controls is more than the keyboard leaves: one row (#1688).
            compact: compact || sideways && typeSize.isAccessibilitySize
        ) {
            adding
            if offersMode, sideways {
                sendModeButton
                    .transition(.opacity)
            }
            if let answer {
                answerButton(answer)
                    .transition(.opacity)
            }
        } speaking: {
            // one microphone at a time: while the room holds it, it stands
            // where dictation's was, alive, and nothing else is added.
            if voice {
                VoiceRoom(live: live)
                    .transition(.opacity)
            } else {
                DictationButton(text: $draft) { model.error = ErrorText(summary: $0) }
            }
        } action: {
            if let stop = state.stopCommand, draft.isEmpty, attachments.isEmpty {
                ComposerAction(title: "Stop", symbol: "stop.fill", look: .stop) {
                    stops += 1
                    Task { await model.run(stop) }
                }
            } else if !compact {
                // at rest there is nothing to send: no button says so.
                let empty = draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && attachments.isEmpty
                // images still uploading would miss this message.
                ComposerAction(
                    title: aim == .goal ? "Set Goal" : "Send", symbol: aim == .goal ? "flag.fill" : "arrow.up",
                    look: empty || uploading ? .idle : .ready
                ) {
                    if aim == .goal {
                        setGoal()
                    } else {
                        submit(target)
                    }
                }
            }
        }
        .modifier(PasteImages { images in
            Task { await add(images.map { image in { image } }) }
        })
    }

    /// The previews worth holding: those of the draft, and those of the
    /// message sent last, which may come back. Every other one is of an
    /// image removed or long sent; decoded, they would add up over a long
    /// session for nothing on screen.
    nonisolated static func kept<Image>(
        _ previews: [String: Image], current: [String], restorable: Set<String>
    ) -> [String: Image] {
        let wanted = restorable.union(current)
        return previews.filter { wanted.contains($0.key) }
    }

    private func placeholder(running: Bool) -> String {
        if !voice, Dictation.shared.owner != nil {
            return "Listening"
        }
        if aim == .goal {
            return "What should it work toward?"
        }
        if model.state.planning {
            return "What should it plan?"
        }
        return running ? "Steer or queue a message" : "Message"
    }

    /// The words become the session's goal. They stay in the field if the
    /// server refuses, with its reason shown.
    private func setGoal() {
        let objective = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !objective.isEmpty else { return }
        sent += 1
        Task {
            if await model.goal(.setGoal(id: EvID.make(), objective: objective)) {
                draft = ""
                aim = nil
            }
        }
    }

    private func submit(_ mode: SessionModel.InputTarget) {
        let text = draft
        let images = attachments
        draft = ""
        attachments = []
        // a refused send hands these back to the draft, pictures and all.
        restorable = Set(images.map(\.ref))
        sent += 1
        model.send(text, mode: mode, attachments: images)
    }

    /// How many more images the draft can take: the server takes eight
    /// per message, counting those still on their way.
    private var room: Int {
        Self.room(attached: attachments.count, pending: pending)
    }

    nonisolated static func room(attached: Int, pending: Int) -> Int {
        max(0, 8 - attached - pending)
    }

    /// Edit puts a refused message whole into the draft, so only into an
    /// empty one: no words, no images, and none still uploading, which
    /// would land on top of the eight it can give back.
    nonisolated static func canTakeBack(draft: String, attached: Int, pending: Int) -> Bool {
        draft.isEmpty && attached == 0 && pending == 0
    }

    /// Picked and pasted images, one queue: their places are held before
    /// anything is awaited, so a paste while a pick uploads, or two quick
    /// pastes, never take more than eight between them.
    private func add(_ loads: [() async -> Data?]) async {
        let taken = min(loads.count, room)
        if taken < loads.count {
            model.error = "A message can have up to 8 images."
        }
        pending += taken
        for (i, load) in loads.prefix(taken).enumerated() {
            defer { pending -= 1 }
            guard let data = await load() else {
                model.error = "This image could not be read."
                continue
            }
            let photo: Photo
            do {
                photo = try await Self.prepare(data)
            } catch {
                // one the server would refuse: nothing was uploaded for
                // it and no preview made. the rest still go.
                model.error = ErrorText(error)
                continue
            }
            if let a = await model.upload(photo.bytes, mime: photo.mime, name: "photo-\(i + 1)") {
                previews[a.ref] = photo.preview
                attachments.append(a)
            }
        }
    }
}

/// An image on the pasteboard, as its bytes.
struct PastedImage: Transferable {
    let data: Data
    static var transferRepresentation: some TransferRepresentation {
        DataRepresentation(importedContentType: .image) { PastedImage(data: $0) }
    }
}

/// Paste, from the edit menu or a hardware keyboard's command-V, hands
/// images to `perform`; text still pastes into the field.
struct PasteImages: ViewModifier {
    let perform: ([Data]) -> Void
    func body(content: Content) -> some View {
        if #available(iOS 27, *) {
            content.pasteDestination(for: PastedImage.self) { perform($0.map(\.data)) }
        } else {
            content
        }
    }
}

/// A message the server did not acknowledge: retry keeps its input id,
/// so a send that did land is not run twice.
struct UnsentRow: View {
    let item: SessionModel.Outgoing
    /// Editing replaces the draft, so it waits for an empty one: two
    /// drafts never merge.
    let canEdit: Bool
    let retry: () -> Void
    let edit: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: item.rejected ? "exclamationmark.circle.fill" : "questionmark.circle.fill")
                .foregroundStyle(item.rejected ? AnyShapeStyle(Theme.failed) : AnyShapeStyle(Theme.inkDim))
            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .font(.footnote.weight(.semibold))
                Text(summary)
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(1)
                // only what is known unsent is offered back to queue.
                if missed {
                    Text("Edit it to send After This Turn.")
                        .font(.footnote)
                        .foregroundStyle(Theme.inkDim)
                }
            }
            Spacer(minLength: 8)
            // only what the server refused can become a new message; one
            // that may have arrived is retried as itself, or left to the
            // session's record to settle.
            if item.rejected {
                Button(action: edit) { Text("Edit").hitTarget() }
                    .buttonStyle(.borderless)
                    .disabled(!canEdit)
            }
            Button(action: retry) { Text("Retry").hitTarget() }
                .buttonStyle(.borderless)
                .fontWeight(.semibold)
        }
        .font(.footnote)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(missed ? "\(title): \(summary). Edit it to send After This Turn." : "\(title): \(summary)")
    }

    /// A steer refused because its turn ended, with no doubtful attempt
    /// before it.
    private var missed: Bool {
        item.rejected && item.failure == SessionModel.missedTurn
    }

    private var title: String {
        missed ? "Its turn ended" : item.rejected ? "Not sent" : "Delivery unconfirmed"
    }

    /// The message's words, and its images when it has any: an image-only
    /// message is not an empty one.
    private var summary: String {
        let images = item.attachments.count
        let count = images == 0 ? "" : "\(images) image\(images == 1 ? "" : "s")"
        return [item.text, count].filter { !$0.isEmpty }.joined(separator: " · ")
    }
}

/// One image of the draft, with a way to take it out.
struct Thumbnail: View {
    let image: UIImage?
    let remove: () -> Void

    var body: some View {
        Group {
            if let image {
                Image(uiImage: image).resizable().scaledToFill()
            } else {
                Image(systemName: "photo").foregroundStyle(Theme.inkDim)
            }
        }
        .frame(width: 52, height: 52)
        .background(Theme.fill)
        .clipShape(.rect(cornerRadius: Radius.card))
        .overlay(alignment: .topTrailing) {
            Button(action: remove) {
                // the reach grows into the image, not past the strip's
                // edge, where the scroll view would not pass a tap on.
                Label("Remove image", systemImage: "xmark.circle.fill")
                    .labelStyle(.iconOnly)
                    .hitTarget(.topTrailing)
            }
            .font(.body)
            .symbolRenderingMode(.palette)
            .foregroundStyle(.white, .black.opacity(0.6))
            .offset(x: 6, y: -6)
        }
    }
}

/// What steps into the card's row when the bar is short of height.
private extension Composer {
    /// Whether when the words arrive can be chosen: during a turn, for
    /// words or images. an image handed back by Edit can wait for the
    /// turn's end as well as words can. a goal is neither: it is set, not
    /// sent into the turn.
    var offersMode: Bool {
        model.state.isRunning && aim == nil
            && (!draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty)
    }

    /// Typing on a phone held sideways: the keyboard leaves the bar a
    /// strip, so what stands above the card moves into its row (#1688).
    var sideways: Bool {
        focused && heightClass == .compact
    }

    /// When the words arrive, as a button of the card's row: its symbol
    /// says the choice, its menu changes it.
    var sendModeButton: some View {
        Menu {
            Picker("Send", selection: $mode) {
                Label("Steer Now", systemImage: "arrow.turn.down.right").tag(Command.InputMode.steer)
                Label("After This Turn", systemImage: "clock").tag(Command.InputMode.queue)
            }
        } label: {
            Image(systemName: mode == .steer ? "arrow.turn.down.right" : "clock")
                .font(.system(size: 17, weight: .medium))
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        .tint(Theme.inkDim)
        .accessibilityLabel("Send")
        .accessibilityValue(mode == .steer ? "Steer Now" : "After This Turn")
        .accessibilityIdentifier("send-mode")
    }

    @ViewBuilder var sendMode: some View {
        let picker = Picker("Send", selection: $mode) {
            Text("Steer Now").tag(Command.InputMode.steer)
            Text("After This Turn").tag(Command.InputMode.queue)
        }
        if typeSize.isAccessibilitySize {
            picker
                .pickerStyle(.menu)
                .accessibilityIdentifier("send-mode")
                .frame(minHeight: 44)
        } else {
            picker
                .pickerStyle(.segmented)
                .controlSize(.small)
                .frame(maxWidth: 280)
        }
    }

    /// A question waits, and the banner that says so stepped aside for
    /// the keyboard: the way to it stays in the card, beside the plus.
    /// The field lets the keyboard go first, so the sheet takes it, and
    /// the draft stays where it is (#1542).
    func answerButton(_ answer: @escaping () -> Void) -> some View {
        Button {
            focused = false
            answer()
        } label: {
            Image(systemName: "questionmark.bubble.fill")
                .font(.system(size: 17, weight: .medium))
                .foregroundStyle(Theme.waiting)
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Answer")
        .accessibilityHint("Opens the question waiting for you")
        .accessibilityIdentifier("composer-answer")
    }
}
