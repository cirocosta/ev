import AppKit
import AVFoundation
import Observation

/// The shortcut belongs to the application, not a conversation window.
/// Only the opt-in persists. There is no tap or microphone prompt by default.
@MainActor @Observable
final class DictateAnywhere {
    private static let key = "dictateAnywhere"
    private let voice: VoiceController
    private let defaults: UserDefaults
    private(set) var enabled: Bool
    private(set) var microphone = AVAuthorizationStatus.notDetermined
    private(set) var accessibility = false
    var permitted: Bool {
        microphone == .authorized && accessibility
    }

    var installed: Bool {
        shortcut != nil
    }

    private var shortcut: DictationShortcut?
    @ObservationIgnored private var availability: Task<Void, Never>?
    @ObservationIgnored private var panel: DictationPanel?
    @ObservationIgnored private var hold: DictationHold?
    @ObservationIgnored private var owner: pid_t?

    init(voice: VoiceController, defaults: UserDefaults = .standard) {
        self.voice = voice
        self.defaults = defaults
        enabled = defaults.bool(forKey: Self.key)
    }

    func enable(_ value: Bool) {
        enabled = value
        defaults.set(value, forKey: Self.key)
        refresh()
    }

    func refresh() {
        microphone = AVCaptureDevice.authorizationStatus(for: .audio)
        accessibility = AXIsProcessTrusted()
        guard enabled, permitted else {
            shutdown()
            return
        }
        guard !installed else { return }
        let listener = DictationShortcut { [weak self] in self?.perform($0, pid: $1) }
        listener.setBusy(voice.busy)
        guard listener.install() else { return }
        shortcut = listener
        availability = Task { [voice] in
            for await busy in Observations({ voice.dictating || voice.live }) {
                listener.setBusy(busy)
            }
        }
    }

    func activated(_ pid: pid_t) {
        if enabled, !permitted {
            refresh()
        }
        if let owner, owner != pid {
            hold?.cancel(FocusedText.Failure.changed.localizedDescription)
        }
    }

    func cancel() {
        hold?.cancel()
        panel?.hide()
    }

    func shutdown() {
        availability?.cancel()
        availability = nil
        shortcut?.remove()
        shortcut = nil
        cancel()
    }

    private func perform(_ action: DictationKeys.Action, pid: pid_t?) {
        switch action {
        case .begin:
            guard !voice.busy, let pid, NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else {
                shortcut?.completed()
                return
            }
            owner = pid
            panel?.hide()
            let recording = DictationHold(
                voice: voice, destination: FocusedText(pid: pid),
                show: { [weak self] in self?.display($0) },
            )
            hold = recording
            recording.start()
        case .finish: hold?.finish()
        case .cancel, .cancelAndPass: hold?.cancel()
        case .swallow: break
        }
    }

    private func display(_ status: DictationHold.Display) {
        if case let .ended(message) = status {
            owner = nil
            hold = nil
            shortcut?.completed()
            // Canceling an in-flight edit during shutdown can synchronously
            // report an uncertain result. Do not reinstall a removed tap.
            guard installed, message != nil else {
                panel?.hide()
                return
            }
            refresh()
        }
        if panel == nil {
            panel = DictationPanel()
        }
        panel?.show(status)
    }
}
