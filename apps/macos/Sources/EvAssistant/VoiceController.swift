import AssistantKit
import AVFoundation
import EvKit
import EvVoice
import Observation

struct VoiceEndpoint: Sendable {
    let link: any RoomLink
    let microphone: Microphone?
}

typealias LiveCall = VoiceCall<VoiceEndpoint>

/// One owner for the window. Permission prompts, recognition results and
/// room admission can finish after the user leaves a chapter.
@MainActor @Observable
final class VoiceController: NSObject {
    enum Stage {
        case idle, preparing, recording, finishing, joining
    }

    @MainActor
    struct Context {
        let page: UUID
        let draft: Draft
        let link: any RoomLink
        let check: () async throws -> Void
        let insert: (String) -> Bool
        let valid: () -> Bool
        let foreground: () -> Bool
        var record: (LiveRoom.LineKey) -> LiveRoom.CaptionRecord = { _ in .pending }

        func permits(_ stage: Stage) -> Bool {
            guard valid() else { return false }
            switch stage {
            case .preparing, .recording, .joining: return foreground()
            case .idle, .finishing: return true
            }
        }
    }

    let call: LiveCall
    var selected: Microphone?
    var notice: String?
    private(set) var stage = Stage.idle
    private(set) var partial = ""
    private(set) var tail = LiveRoom.Tail()
    private(set) var owner: UUID?
    // A hold in another app owns the microphone independently of the
    // visible chapter. Switching chapters must not stop it or focus a draft.
    var shortcutActive = false
    @ObservationIgnored private let allow: @Sendable () async -> Bool
    @ObservationIgnored private let make: @MainActor (Microphone?) -> any Dictating
    let finishTimeout: Duration
    let recordingLimit: Duration
    @ObservationIgnored private var context: Context?
    @ObservationIgnored private var speech: (any Dictating)?
    @ObservationIgnored private var pending: Task<Void, Never>?
    @ObservationIgnored private var ticket = 0

    init(
        daemon: Daemon = Daemon(),
        allow: @escaping @Sendable () async -> Bool = Microphone.allow,
        make: (@MainActor (Microphone?) -> any Dictating)? = nil,
        finishTimeout: Duration = .seconds(55),
        recordingLimit: Duration = .seconds(300),
        rooms: @escaping LiveCall.Rooms = { endpoint, id, muted in
            CodexRoom(
                link: endpoint.link, session: id, sound: MacSound(selected: endpoint.microphone),
                muted: muted, trace: nil, allowed: { AVCaptureDevice.authorizationStatus(for: .audio) == .authorized },
            )
        },
    ) {
        self.allow = allow
        self.make = make ?? { Dictation(daemon: daemon, selected: $0) }
        self.finishTimeout = finishTimeout
        self.recordingLimit = recordingLimit
        call = LiveCall(prepare: {}, bothSides: true, rooms: rooms)
    }

    var busy: Bool {
        shortcutActive || stage != .idle || call.isOn
    }

    var live: Bool {
        stage == .joining || call.isOn
    }

    var connected: Bool {
        call.phase == .listening || call.phase == .speaking
    }

    var dictating: Bool {
        stage == .preparing || stage == .recording || stage == .finishing
    }

    var dictationID: Int? {
        dictating ? ticket : nil
    }

    private func begin(_ next: Stage, context: Context) -> Int? {
        guard !busy, context.permits(next) else { return nil }
        if owner != context.page {
            tail = LiveRoom.Tail()
        }
        owner = context.page
        self.context = context
        notice = nil
        stage = next
        ticket += 1
        return ticket
    }

    private func current(_ id: Int) -> Bool {
        guard ticket == id else { return false }
        guard context?.permits(stage) == true else {
            leave()
            return false
        }
        return true
    }

    private func permitted(_ id: Int) async -> Bool {
        guard current(id) else { return false }
        #if DEBUG
            if RoomDemo.isOn {
                return true
            }
        #endif
        let granted = await allow()
        guard current(id) else { return false }
        if !granted {
            stop()
            notice = "Allow Microphone in System Settings → Privacy & Security to use voice."
        }
        return granted
    }

    func dictate(_ context: Context) {
        guard let id = begin(.preparing, context: context) else { return }
        pending = Task { [weak self] in
            guard let self, await permitted(id) else { return }
            let speech = recognizer()
            self.speech = speech
            do {
                try await speech.start { [weak self] text, final, problem in
                    guard let self, current(id) else { return }
                    if let problem {
                        stop()
                        notice = problem
                    } else if final {
                        complete(text ?? "")
                    } else if let text {
                        partial = text
                    }
                }
                guard current(id) else { return }
                stage = .recording
                try await Task.sleep(for: recordingLimit)
                guard current(id), stage == .recording else { return }
                finishDictating()
            } catch {
                guard !Task.isCancelled, current(id) else { return }
                stop()
                notice = error.localizedDescription
            }
        }
    }

    func recognizer() -> any Dictating {
        #if DEBUG
            if RoomDemo.isOn {
                return DictationDemo()
            }
        #endif
        return make(selected)
    }

    func finishDictating() {
        if stage == .preparing {
            stop()
            notice = "Press and hold the microphone, then speak when Dictating appears."
            return
        }
        guard stage == .recording else { return }
        let id = ticket
        stage = .finishing
        pending?.cancel()
        speech?.finish()
        guard stage == .finishing else { return }
        pending = Task {
            // Allow the daemon to drain queued audio and confirm its final.
            do { try await Task.sleep(for: finishTimeout) } catch { return }
            guard current(id) else { return }
            stop()
            notice = "Dictation timed out. Try again."
        }
    }

    private func complete(_ text: String) {
        guard stage == .finishing else {
            stop()
            notice = "Dictation ended before you finished. Try again."
            return
        }
        let words = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if let context, !words.isEmpty {
            let draft = context.draft
            if draft.busy || draft.pending != nil || !context.insert(words) {
                stop()
                notice = "The draft changed. Copy your dictation to keep it.\n\(words)"
                return
            }
        }
        stop()
        notice = words.isEmpty ? "No speech detected." : nil
    }

    func join(_ context: Context) {
        guard let id = begin(.joining, context: context) else { return }
        pending = Task {
            do {
                #if DEBUG
                    if RoomDemo.isOn {
                        return start(context, id: id)
                    }
                #endif
                try await context.check()
                guard await permitted(id) else { return }
                start(context, id: id)
            } catch {
                guard current(id) else { return }
                stop()
                notice = error.localizedDescription
            }
        }
    }

    private func start(_ context: Context, id: Int) {
        guard current(id) else { return }
        stage = .idle
        call.start(
            room: VoiceEndpoint(link: context.link, microphone: selected), session: context.draft.target.session,
            valid: context.valid,
            hold: { [weak self] lines in
                guard let self, current(id) else { return }
                tail.hold(lines, record: context.record)
            },
            report: { [weak self] message in
                guard let self, current(id) else { return }
                notice = message
            },
        )
    }

    func published(_ view: Conversation, page: UUID) {
        if owner == page, tail.watching {
            tail.show(through: view.cursor, record: view.caption)
        }
    }

    func dismissCaptionWarning() {
        tail.dismissWarning()
    }

    /// Invalidate callbacks before stopping their source. An interrupted
    /// call stays stopped until the person explicitly rejoins.
    func stop() {
        ticket += 1
        pending?.cancel()
        pending = nil
        speech?.cancel()
        speech = nil
        stage = .idle
        partial = ""
        context = nil
        call.end()
        #if DEBUG
            if RoomDemo.isOn {
                tail = LiveRoom.Tail()
            }
        #endif
    }

    func leave() {
        stop()
        tail = LiveRoom.Tail()
        owner = nil
        notice = nil
    }

    func deactivate() {
        // Connected calls follow the user. A released dictation has
        // already closed its microphone and only awaits confirmation.
        guard stage != .idle, stage != .finishing else { return }
        let wasDictating = dictating
        stop()
        notice = wasDictating
            ? "Dictation stopped when you left ev."
            : "Start Live Voice again to finish connecting."
    }

    func suspend() {
        guard stage != .idle || call.isOn else { return }
        let wasDictating = dictating
        stop()
        notice = wasDictating ? "Dictation stopped." : "Live Voice stopped. Start a new call to continue."
    }
}
