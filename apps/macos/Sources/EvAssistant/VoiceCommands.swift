import SwiftUI

struct VoiceActions {
    let canDictate: Bool
    let canJoin: Bool
    let dictate: @MainActor () -> Void
    let join: @MainActor () -> Void
}

extension FocusedValues {
    @Entry var voiceActions: VoiceActions?
}

struct VoiceCommands: Commands {
    @FocusedValue(\.voiceActions) private var actions
    @Environment(\.openWindow) private var openWindow
    let voice: VoiceController

    var body: some Commands {
        CommandMenu("Voice") {
            if voice.dictating {
                Button("Finish Dictation") { voice.finishDictating() }
                    .keyboardShortcut("d", modifiers: [.command, .shift])
                    .disabled(voice.stage != .recording)
                Button("Cancel Dictation") { voice.stop() }
            } else {
                Button("Start Dictation") { actions?.dictate() }
                    .keyboardShortcut("d", modifiers: [.command, .shift])
                    .disabled(actions?.canDictate != true)
            }
            Button("Dictate Anywhere…") { openWindow(id: "dictation") }
            Button("Choose Microphone…") {
                voice.inputs().popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil)
            }.disabled(actions == nil || voice.busy)
            Divider()
            if voice.live {
                Button(voice.call.muted ? "Unmute" : "Mute") { voice.call.toggleMute() }
                    .keyboardShortcut("m", modifiers: [.command, .shift])
                    .disabled(!voice.connected)
                Button("Interrupt Reply") { voice.call.interrupt() }
                    .keyboardShortcut(".")
                    .disabled(voice.call.phase != .speaking)
                if voice.connected {
                    Button("End Live Voice") { voice.stop() }
                        .keyboardShortcut("e", modifiers: [.command, .shift])
                } else {
                    Button(voice.call.phase == .interrupted ? "Dismiss" : "Cancel Connection") { voice.stop() }
                        .keyboardShortcut(.cancelAction)
                }
            } else {
                Button("Start Live Voice") { actions?.join() }
                    .keyboardShortcut("v", modifiers: [.command, .control])
                    .disabled(actions?.canJoin != true)
            }
        }
    }
}

/// Put the microphone controls within reach when another app is in front.
struct VoiceMenuBar: Scene {
    let voice: VoiceController

    private var icon: String {
        guard voice.connected else {
            return voice.call.phase == .interrupted ? "exclamationmark.circle" : "ellipsis.circle"
        }
        return voice.call.muted ? "mic.slash.fill" : "mic.fill"
    }

    var body: some Scene {
        // AppKit also writes this binding while installing the status
        // item. Only the call determines whether the item is present.
        MenuBarExtra(isInserted: .constant(voice.live)) {
            VoiceMenu(voice: voice)
        } label: {
            Image(systemName: icon).accessibilityLabel("ev Live Voice, \(voice.microphoneStatus)")
        }
    }
}

private struct VoiceMenu: View {
    let voice: VoiceController
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        Text("ev Live Voice · \(voice.microphoneStatus)")
        Button("Show ev Assistant") {
            NSApp.unhide(nil)
            openWindow(id: "assistant")
            NSApp.activate()
        }
        Divider()
        if voice.connected {
            Button(voice.call.muted ? "Unmute" : "Mute") { voice.call.toggleMute() }
            Button("Interrupt Reply") { voice.call.interrupt() }
                .disabled(voice.call.phase != .speaking)
            Button("End Live Voice") { voice.stop() }
        } else {
            Button(voice.call.phase == .interrupted ? "Dismiss" : "Cancel Connection") { voice.stop() }
        }
    }
}
