import SwiftUI

/// A press owns its release even if the pointer moves outside the icon.
/// Keyboard and accessibility activation toggle recording instead.
struct MicButton: NSViewRepresentable {
    let voice: VoiceController
    let start: () -> Void

    func makeNSView(context _: Context) -> Press {
        let button = Press()
        button.isBordered = false
        button.imagePosition = .imageOnly
        button.target = button
        button.action = #selector(Press.toggle)
        return button
    }

    func updateNSView(_ button: Press, context: Context) {
        button.voice = voice
        button.start = start
        button.isEnabled = context.environment.isEnabled
        let live = voice.dictating
        let name = live ? "checkmark" : "mic"
        button.image = NSImage(systemSymbolName: name, accessibilityDescription: nil)?
            .withSymbolConfiguration(.init(pointSize: 15, weight: .medium))
        button.contentTintColor = .labelColor
        button.setAccessibilityLabel(live ? "Finish dictation" : "Dictate")
        button.toolTip = live ? "Finish dictation" : "Hold to dictate with Codex. Right-click to choose a microphone."
    }

    final class Press: NSButton {
        weak var voice: VoiceController?
        var start: () -> Void = {}
        private var held: Int?

        @objc func toggle() {
            guard isEnabled, let voice else { return }
            if voice.dictating {
                voice.finishDictating()
            } else {
                start()
            }
        }

        override func accessibilityPerformPress() -> Bool {
            guard isEnabled else { return false }
            toggle()
            return true
        }

        override func mouseDown(with event: NSEvent) {
            guard isEnabled, let voice else { return }
            if event.modifierFlags.contains(.control) {
                rightMouseDown(with: event)
                return
            }
            if voice.dictating {
                voice.finishDictating()
            } else {
                start()
                held = voice.dictationID
            }
        }

        override func mouseUp(with _: NSEvent) {
            release()?.finishDictating()
        }

        override func viewWillMove(toWindow newWindow: NSWindow?) {
            if newWindow == nil {
                release()?.stop()
            }
            super.viewWillMove(toWindow: newWindow)
        }

        /// A shortcut or app switch can end the press before mouse-up.
        private func release() -> VoiceController? {
            defer { held = nil }
            guard let held, held == voice?.dictationID else { return nil }
            return voice
        }

        override func rightMouseDown(with event: NSEvent) {
            guard let voice, !voice.busy else { return }
            NSMenu.popUpContextMenu(voice.inputs(), with: event, for: self)
        }
    }
}

extension VoiceController {
    func inputs() -> NSMenu {
        let menu = NSMenu(title: "Microphone")
        menu.addItem(.sectionHeader(title: "Microphone"))
        menu.addItem(input(nil))
        menu.addItem(.separator())
        let loading = menu.addItem(withTitle: "Finding microphones…", action: nil, keyEquivalent: "")
        Task { [weak menu] in
            let devices = await Task.detached { try? Microphone.list() }.value
            guard let menu else { return }
            guard let devices, !devices.isEmpty else {
                loading.title = "No microphones found"
                return
            }
            menu.removeItem(loading)
            if let selected, !devices.contains(where: { $0.id == selected.id }) {
                let missing = menu.addItem(withTitle: "\(selected.name) (Unavailable)", action: nil, keyEquivalent: "")
                missing.state = .on
            }
            for device in devices {
                menu.addItem(input(device))
            }
        }
        return menu
    }

    private func input(_ mic: Microphone?) -> NSMenuItem {
        let item = NSMenuItem(title: mic?.name ?? "System Default", action: #selector(choose), keyEquivalent: "")
        item.target = self
        item.representedObject = mic
        item.state = mic?.id == selected?.id ? .on : .off
        return item
    }

    @objc private func choose(_ item: NSMenuItem) {
        guard !busy else { return }
        selected = item.representedObject as? Microphone
    }
}
