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
    @State private var focused = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.verticalSizeClass) private var heightClass
    @State private var photos: [PhotosPickerItem] = []
    @State private var picking = false
    @State private var pickerIncarnation: String?
    /// What the words being written are for, when not a message.
    @Binding var planDraft: PlanDraft?
    @Binding var aim: UUID?
    @Binding var planRequest: UUID?
    @State private var revision = 0
    @State private var settingGoal = false
    @State private var menuReceipt: SessionModel.PlanningReceipt?
    @State private var menuFailure: String?
    @State private var menuUnknown: Int?
    @State private var menuUnknownLineage: String?

    enum PlanDraft: Equatable {
        case pending
        case receipt(SessionModel.PlanningReceipt, enabled: Bool = true)
        case refused
        case notAttempted
        case unknown(Int)
    }

    private var proof: SessionModel.PlanningReceipt? {
        if case let .receipt(receipt, _) = planDraft { return receipt }
        return nil
    }

    private var intendedPlanning: Bool {
        if case let .receipt(_, enabled) = planDraft { return enabled }
        return planDraft != nil || model.state.planningSelected
    }

    private var canSend: Bool {
        planRequest == nil && aim == nil && (planDraft == nil || (model.planningReceiptReached
            && proof.map { model.confirmsPlanning($0, enabled: intendedPlanning, selected: mode == .queue || !intendedPlanning) } == true))
    }

    private var status: String? {
        if menuSuperseded { return "Plan change superseded" }
        if menuUnknown != nil { return "Plan change unconfirmed" }
        if planRequest != nil { return "Confirming Plan change…" }
        if let menuFailure { return menuFailure }
        return switch planDraft {
        case .pending: "Confirming Plan…"
        case .receipt: canSend ? (intendedPlanning ? "Plan draft" : "Go draft") : "Mode not confirmed"
        case .refused: "Plan change refused"
        case .notAttempted: "Waiting for the session feed"
        case .unknown: "Plan change unconfirmed"
        case nil: nil
        }
    }

    private var menuSettled: Bool {
        if let menuUnknown {
            return model.planningFeedReplayed(after: menuUnknown)
                && model.lineage == menuUnknownLineage && !model.state.planningSelected
        }
        if let menuReceipt {
            return model.planningReceiptReached && model.confirmsPlanning(menuReceipt, enabled: false)
        }
        return false
    }

    private var menuSuperseded: Bool {
        guard model.caughtUp else { return false }
        if let menuUnknown {
            return model.planningFeedReplayed(after: menuUnknown)
                && (model.lineage != menuUnknownLineage || model.state.planningSelected)
        }
        guard let menuReceipt else { return false }
        return Self.modeWasSuperseded(
            sameLineage: model.lineage == menuReceipt.lineage,
            reachedReceipt: model.planningReceiptReached,
            matchesMode: !model.state.planningSelected
        )
    }

    nonisolated static func modeWasSuperseded(sameLineage: Bool, reachedReceipt: Bool, matchesMode: Bool) -> Bool {
        !sameLineage || (reachedReceipt && !matchesMode)
    }

    private func changeMenuPlan(_ enabled: Bool) {
        guard planRequest == nil, !settingGoal, planDraft == nil || canCancelPlanDraft else { return }
        mode = .queue
        menuFailure = nil
        if enabled {
            requestPlan()
            return
        }
        planRequest = UUID()
        aim = nil
        let lineage = model.lineage
        Task {
            switch await model.confirmPlan(enabled) {
            case let .accepted(receipt):
                menuReceipt = receipt
            case .unknown:
                let generation = model.planningFeedGeneration
                menuUnknownLineage = lineage
                menuUnknown = generation
                model.reconcilePlanning()
            case .refused:
                menuFailure = "Could not turn off Plan mode"
                planRequest = nil
            case .notAttempted:
                menuFailure = "Plan mode unchanged: no current owner journal"
                planRequest = nil
            }
        }
    }

    nonisolated static func canChooseGoal(planPending: Bool, settingGoal: Bool, goalAvailable: Bool) -> Bool {
        !planPending && !settingGoal && goalAvailable
    }

    private var canChooseGoal: Bool {
        Self.canChooseGoal(planPending: planRequest != nil, settingGoal: settingGoal, goalAvailable: goalAvailable)
    }

    private var canCancelPlanDraft: Bool {
        guard planRequest == nil else { return false }
        guard case let .unknown(generation) = planDraft else { return true }
        return model.planningFeedReplayed(after: generation)
    }

    private var cancelPlanTitle: String {
        if case .unknown = planDraft { return "Keep Draft and Use Current Mode" }
        return intendedPlanning ? "Cancel Plan Draft" : "Cancel Go Draft"
    }

    private var canRetryPlan: Bool {
        guard model.caughtUp, planRequest == nil else { return false }
        switch planDraft {
        case let .unknown(generation): return model.planningFeedReplayed(after: generation)
        case .receipt: return !canSend
        case .refused, .notAttempted: return model.lineage != nil
        default: return false
        }
    }

    private func requestPlan() {
        guard planRequest == nil else { return }
        mode = .queue
        let request = UUID()
        planRequest = request
        aim = nil
        menuFailure = nil
        planDraft = .pending
        Task {
            let outcome = await model.confirmPlan()
            guard planRequest == request else { return }
            planRequest = nil
            guard planDraft == .pending else { return }
            planDraft = Self.planDraft(after: outcome, generation: model.planningFeedGeneration)
            if case .unknown = outcome { model.reconcilePlanning() }
        }
    }

    nonisolated static func planDraft(after outcome: SessionModel.PlanningOutcome, generation: Int) -> PlanDraft {
        switch outcome {
        case let .accepted(receipt): .receipt(receipt)
        case .refused: .refused
        case .notAttempted: .notAttempted
        case .unknown: .unknown(generation)
        }
    }

    private var editor: Binding<String> {
        Binding(get: { draft }, set: { raw in
            revision += 1
            draft = raw
        })
    }

    /// A command counts once whitespace follows it: a bare `/plan` sends
    /// nothing, so `/planner` typed a key at a time stays text.
    private func rewrite(_ raw: String, caret: Int) -> (String, Int)? {
        if case let .unknown(generation) = planDraft, !model.planningFeedReplayed(after: generation) { return nil }
        guard planRequest == nil, !settingGoal, let parsed = Draft.Mode.typed(raw) else { return nil }
        switch parsed.mode {
        case .plan: requestPlan()
        case .goal:
            planDraft = nil
            aim = UUID()
        }
        let removed = raw.utf16.count - parsed.text.utf16.count
        return (parsed.text, max(0, min(parsed.text.utf16.count, caret - removed)))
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
    @State private var mode: Command.InputMode = .queue

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if typeSize.isAccessibilitySize, !singleRow, model.state.isRunning, aim == nil, !compact {
                sendMode.transition(.opacity)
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
            if let status {
                Text(status).font(.footnote)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("composer-mode-status")
            }
            card(state: model.state)
        }
        .onChange(of: menuReceipt ?? proof, initial: true) { _, receipt in model.watchPlanningReceipt(receipt) }
        .onChange(of: menuSettled) { _, settled in
            if settled {
                planDraft = nil
                menuUnknown = nil
                menuReceipt = nil
                planRequest = nil
            }
        }
        .onChange(of: focused) { _, now in typing = now }
        .onChange(of: model.state.planningPending) { _, _ in mode = .queue }
        .onChange(of: model.state.runningTurn) { _, turn in if turn == nil { mode = .queue } }
        .animation(Motion.toggle(reduceMotion), value: aim)
        .animation(Motion.toggle(reduceMotion), value: model.state.planning)
        .animation(Motion.toggle(reduceMotion), value: model.state.goal?.status)
        .sensoryFeedback(.impact(weight: .light), trigger: sent)
        // stopping is consequential, so it feels heavier than sending.
        .sensoryFeedback(.impact(weight: .heavy), trigger: stops)
        .onChange(of: attachments) { _, now in
            previews = Self.kept(previews, current: now.map(\.ref), restorable: restorable)
        }
        .onChange(of: photos) { _, items in
            guard !items.isEmpty else { return }
            photos = []
            guard let pickerIncarnation else { return }
            add(items.map { item in { try? await item.loadTransferable(type: Data.self) } }, to: pickerIncarnation)
        }
    }

    /// The chosen delivery timing, in the same row as Send.
    private var sendMode: some View {
        let title = mode == .steer ? "Steer now" : "After this turn"
        return Menu {
            Picker("Delivery", selection: $mode) {
                Text("Steer Now").tag(Command.InputMode.steer)
                Text("After This Turn").tag(Command.InputMode.queue)
            }
        } label: {
            HStack(spacing: Space.tight) {
                if singleRow {
                    Image(systemName: mode == .steer ? "arrow.turn.down.right" : "clock")
                        .font(.system(size: 17, weight: .medium))
                } else {
                    Text(title).font(.footnote.weight(.medium)).lineLimit(1)
                }
                Image(systemName: "chevron.down")
                    .font(singleRow ? .system(size: 10, weight: .semibold) : .caption2.weight(.semibold))
            }
            .foregroundStyle(Theme.inkDim)
            .padding(.horizontal, Space.tight)
            .frame(minWidth: 44, minHeight: 44)
            .contentShape(.rect)
        }
        .tint(Theme.ink)
        .accessibilityLabel("Delivery timing")
        .accessibilityValue(title)
        .accessibilityIdentifier("send-mode")
        .sensoryFeedback(.selection, trigger: mode)
    }

    /// A question waits, and the banner that says so stepped aside for
    /// the keyboard: the way to it stays in the card, beside the plus.
    /// The field lets the keyboard go first, so the sheet takes it, and
    /// the draft stays where it is (#1542).
    private func answerButton(_ answer: @escaping () -> Void) -> some View {
        Button {
            focused = false
            answer()
        } label: {
            Image(systemName: "questionmark.bubble.fill")
                .font(.system(size: 17, weight: .medium))
                .foregroundStyle(Theme.inkDim)
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Answer")
        .accessibilityHint("Opens the question waiting for you")
        .accessibilityIdentifier("composer-answer")
    }

    /// The plus: what a message or the page can take.
    private var adding: some View {
        // one way in to everything a message or the page can take:
        // pictures now, a conversation by voice, and what comes later.
        // the card stays a field and a microphone.
        Menu {
            Button("Photos", systemImage: "photo.on.rectangle") {
                pickerIncarnation = photoDestination()
                picking = pickerIncarnation != nil
            }
            .disabled(room == 0)
            // a conversation by voice starts from an empty field, and
            // not while the other microphone listens.
            Button("Live Voice", systemImage: "waveform", action: startLive)
                .disabled(voice || Dictation.shared.owner != nil || !draft.isEmpty)
            Divider()
            // what is written next is not a message but what the
            // session works toward, turn after turn, until it is done.
            if menuSuperseded {
                Button("Keep Draft and Use Current Mode", systemImage: "xmark") {
                    guard menuSuperseded else { return }
                    menuReceipt = nil
                    menuUnknown = nil
                    planRequest = nil
                }
            } else if aim != nil {
                Button("Cancel Goal", systemImage: "flag.slash") { aim = nil }
            } else if planDraft != nil {
                if canRetryPlan {
                    Button(intendedPlanning ? "Retry Plan" : "Retry Go", systemImage: "arrow.clockwise") {
                        if intendedPlanning { requestPlan() } else { changeMenuPlan(false) }
                    }
                }
                Button(cancelPlanTitle, systemImage: "xmark") {
                    guard canCancelPlanDraft else { return }
                    planDraft = nil
                }
                .disabled(!canCancelPlanDraft)
            } else {
                Button("Goal", systemImage: "flag") {
                    guard canChooseGoal else { return }
                    aim = UUID()
                    focused = true
                }
                .disabled(!canChooseGoal)
            }
            // the model drafts a plan and changes nothing until asked.
            Toggle("Plan Mode", systemImage: "list.bullet.clipboard", isOn: Binding(
                get: { aim == nil && intendedPlanning },
                set: changeMenuPlan
            ))
            .disabled(planRequest != nil || settingGoal || (planDraft != nil && !canCancelPlanDraft))
        } label: {
            let planning = aim == nil && intendedPlanning
            let symbol = planning ? "list.bullet.clipboard" : aim != nil || workingGoal ? "flag" : "plus"
            Image(systemName: symbol)
                .font(.system(size: 17, weight: .medium))
                .foregroundStyle(glow ?? Theme.inkDim)
                .contentTransition(reduceMotion ? .identity : .symbolEffect(.replace))
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        // the accent is send's; this is neutral.
        .tint(Theme.inkDim)
        .accessibilityLabel("Add")
        .accessibilityValue(status ?? (aim != nil ? "Goal draft" : model.state.planningSelected ? "Plan mode"
            : workingGoal ? "Goal in progress" : ""))
        .photosPicker(
            isPresented: $picking, selection: $photos,
            maxSelectionCount: max(1, room), matching: .images
        )
    }

    private var workingGoal: Bool {
        model.state.goal?.status == .working
    }

    private var glow: Color? {
        if aim != nil {
            return Theme.goalMode
        }
        if intendedPlanning {
            return Theme.planMode
        }
        return workingGoal ? Theme.goalMode : nil
    }

    /// At rest, one line: nothing typed, nothing attached, and the field
    /// not in use. It opens when it is.
    private var compact: Bool {
        !focused && draft.isEmpty && attachments.isEmpty && !uploading && aim == nil && planDraft == nil
    }

    private var singleRow: Bool {
        focused && heightClass == .compact && typeSize.isAccessibilitySize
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
            placeholder: placeholder(running: running), text: editor,
            native: (focus: $focused, rewrite: rewrite), lines: 1 ... 6,
            compact: compact, singleRow: singleRow, glow: glow
        ) {
            adding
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
                DictationButton(text: $draft, color: glow ?? Theme.inkDim) { model.error = ErrorText(summary: $0) }
            }
        } action: {
            if aim == nil, let stop = state.stopCommand, draft.isEmpty, attachments.isEmpty {
                ComposerAction(title: "Stop", symbol: "stop.fill", look: .stop) {
                    stops += 1
                    Task { await model.run(stop) }
                }
            } else if !compact {
                // at rest there is nothing to send: no button says so.
                let empty = draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && attachments.isEmpty
                // images still uploading would miss this message.
                if running, aim == nil, !typeSize.isAccessibilitySize || singleRow {
                    sendMode
                        .transition(.opacity)
                }
                if aim != nil || (canSend && (planDraft == nil || !empty)) {
                    ComposerAction(
                        title: aim != nil ? "Set Goal" : "Send", symbol: aim != nil ? "flag.fill" : "arrow.up",
                        look: empty || uploading ? .idle : .ready, accent: glow
                    ) {
                        if aim != nil { setGoal() } else { submit(target) }
                    }
                    .disabled(aim != nil && (settingGoal || empty || !goalAvailable))
                }
            }
        }
        .tint(glow ?? .accentColor)
        .modifier(PasteImages { images in
            guard let incarnation = photoDestination() else { return }
            add(images.map { image in { image } }, to: incarnation)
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
        if aim != nil {
            return "What should it work toward?"
        }
        if intendedPlanning {
            return model.state.proposal != nil && !running ? "Ask for changes" : "What should it plan?"
        }
        return running ? "Steer or queue a message" : "Message"
    }

    /// The words become the session's goal. They stay in the field if the
    /// server refuses, with its reason shown.
    private var goalAvailable: Bool { model.state.goal.map { $0.status == .done } ?? true }

    private func setGoal() {
        let objective = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let intent = aim, planDraft == nil, planRequest == nil, goalAvailable, !settingGoal, !objective.isEmpty else { return }
        let submittedRevision = revision
        let submittedText = draft
        settingGoal = true
        sent += 1
        Task {
            defer { settingGoal = false }
            if await model.goal(.setGoal(id: EvID.make(), objective: objective)),
               aim == intent, revision == submittedRevision, draft == submittedText
            {
                draft = ""
                aim = nil
            }
        }
    }

    private func submit(_ mode: SessionModel.InputTarget) {
        guard canSend, !uploading else { return }
        let images = attachments
        let receipt = mode.turn != nil && !intendedPlanning ? nil : proof
        let expected = mode.turn == nil && receipt != nil ? intendedPlanning : nil
        guard model.send(draft, mode: mode, attachments: images, planningReceipt: receipt, expectedPlanning: expected) != nil else { return }
        // Keep the selected Plan intent for the next draft, not just this send.
        draft = ""
        attachments = []
        // a refused send hands these back to the draft, pictures and all.
        restorable = Set(images.map(\.ref))
        sent += 1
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

    /// Capture the destination before opening the picker or preparing pasted images.
    private func photoDestination() -> String? {
        do {
            return try model.setupIncarnation()
        } catch {
            model.error = ErrorText(error)
            return nil
        }
    }

    /// Picked and pasted images, one queue: their places are held before
    /// anything is awaited, so a paste while a pick uploads, or two quick
    /// pastes, never take more than eight between them.
    private func add(_ loads: [() async -> Data?], to incarnation: String) {
        let taken = min(loads.count, room)
        if taken < loads.count {
            model.error = "A message can have up to 8 images."
        }
        guard taken > 0 else { return }
        pending += taken
        Task { await upload(loads.prefix(taken), incarnation: incarnation) }
    }

    private func upload(_ loads: ArraySlice<() async -> Data?>, incarnation: String) async {
        for (i, load) in loads.enumerated() {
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
            if let attachment = await model.upload(
                photo.bytes, mime: photo.mime, name: "photo-\(i + 1)", expectedIncarnation: incarnation
            ), model.inputAvailable(incarnation) {
                previews[attachment.ref] = photo.preview
                attachments.append(attachment)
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
    let dismiss: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize
    @ScaledMetric(relativeTo: .footnote) private var actionSpacing = Space.close

    private var rejectedPlanComment: Bool {
        item.rejected && item.planRevision != nil
    }

    var body: some View {
        let layout = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: Space.tight))
            : AnyLayout(HStackLayout(spacing: 10))
        layout {
            message
            if !typeSize.isAccessibilitySize {
                Spacer(minLength: 8)
            }
            actions
        }
        .font(.footnote)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(accessibleSummary)
    }

    private var message: some View {
        HStack(alignment: typeSize.isAccessibilitySize ? .firstTextBaseline : .center, spacing: 10) {
            Image(systemName: item.rejected ? "exclamationmark.circle.fill" : "questionmark.circle.fill")
                .foregroundStyle(item.rejected ? AnyShapeStyle(Theme.failed) : AnyShapeStyle(Theme.inkDim))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .fontWeight(.semibold)
                Text(rejectedPlanComment ? item.failure ?? summary : summary)
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(rejectedPlanComment ? 3 : typeSize.isAccessibilitySize ? 2 : 1)
                if item.failure == SessionModel.upgradeMessage || item.failure == SessionModel.missingInputIdentity {
                    Text(item.failure ?? "")
                        .foregroundStyle(Theme.inkDim)
                }
                // only what is known unsent is offered back to queue.
                if missed {
                    Text("Edit it to send After This Turn.")
                        .foregroundStyle(Theme.inkDim)
                }
            }
        }
    }

    private var actions: some View {
        HStack(spacing: actionSpacing) {
            // only what the server refused can become a new message; one
            // that may have arrived is retried as itself, or left to the
            // session's record to settle.
            if item.rejected, item.planRevision == nil {
                Button(action: edit) { Text("Edit").hitTarget() }
                    .buttonStyle(.borderless)
                    .disabled(!canEdit)
            }
            if rejectedPlanComment {
                Button(action: dismiss) { Text("Dismiss").hitTarget() }
                    .buttonStyle(.borderless)
                    .contextMenu {
                        Button("Copy Feedback", systemImage: "doc.on.doc") { UIPasteboard.general.string = item.text }
                    }
            } else if !item.discarded && item.expectedIncarnation != nil {
                Button(action: retry) { Text("Retry").hitTarget() }
                    .buttonStyle(.borderless)
                    .fontWeight(.semibold)
            }
        }
    }

    private var accessibleSummary: String {
        if missed {
            return "\(title): \(summary). Edit it to send After This Turn."
        }
        if item.failure == SessionModel.upgradeMessage { return "\(title): \(summary). \(SessionModel.upgradeMessage)" }
        if item.failure == SessionModel.missingInputIdentity { return "\(title): \(summary). \(SessionModel.missingInputIdentity)" }
        return "\(title): \(rejectedPlanComment ? item.failure ?? summary : summary)"
    }

    /// A steer refused because its turn ended, with no doubtful attempt
    /// before it.
    private var missed: Bool {
        item.rejected && item.failure == SessionModel.missedTurn
    }

    private var title: String {
        item.discarded ? "Discarded before delivery" : missed ? "Its turn ended" : item.rejected ? "Not sent" : "Delivery unconfirmed"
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
    var number: Int?
    var identifier: String?
    let remove: () -> Void

    var body: some View {
        Group {
            if let image {
                Image(uiImage: image).resizable().scaledToFill()
            } else if let number {
                Text(number, format: .number)
                    .font(.footnote.weight(.semibold).monospacedDigit())
                    .foregroundStyle(Theme.ink)
                    .lineLimit(1)
                    .minimumScaleFactor(0.5)
                    .padding(6)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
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
                Label(number.map { "Remove photo \($0)" } ?? "Remove image", systemImage: "xmark.circle.fill")
                    .labelStyle(.iconOnly)
                    .hitTarget(.topTrailing)
            }
            .font(.body)
            .symbolRenderingMode(.palette)
            .foregroundStyle(.white, .black.opacity(0.6))
            .offset(x: 6, y: -6)
            .modifier(PhotoRemovalAccessibility(identifier: identifier, hasPreview: image != nil))
        }
    }
}

private struct PhotoRemovalAccessibility: ViewModifier {
    let identifier: String?
    let hasPreview: Bool

    func body(content: Content) -> some View {
        if let identifier {
            content
                .accessibilityIdentifier(identifier)
                .accessibilityValue(hasPreview ? "Preview available" : "Preview unavailable")
        } else {
            content
        }
    }
}
