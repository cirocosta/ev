import SwiftUI

struct VoiceActions {
    let voice: VoiceController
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
    private var voice: VoiceController? {
        actions?.voice
    }

    var body: some Commands {
        CommandMenu("Voice") {
            if let voice, voice.dictating {
                Button("Finish Dictation") { voice.finishDictating() }
                    .keyboardShortcut("d", modifiers: [.command, .shift])
                    .disabled(voice.stage != .recording)
                Button("Cancel Dictation") { voice.stop() }
            } else {
                Button("Start Dictation") { actions?.dictate() }
                    .keyboardShortcut("d", modifiers: [.command, .shift])
                    .disabled(actions?.canDictate != true)
            }
            Button("Choose Microphone…") {
                voice?.inputs().popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil)
            }.disabled(voice == nil || voice?.busy == true)
            Divider()
            if let voice, voice.live {
                Button(voice.call.muted ? "Unmute" : "Mute") { voice.call.toggleMute() }
                    .keyboardShortcut("m", modifiers: [.command, .shift])
                    .disabled(!voice.connected)
                Button("Interrupt Reply") { voice.call.interrupt() }
                    .disabled(voice.call.phase != .speaking)
                Button("End Live Voice") { voice.stop() }
                    .keyboardShortcut("e", modifiers: [.command, .shift])
            } else {
                Button("Start Live Voice") { actions?.join() }
                    .keyboardShortcut("v", modifiers: [.command, .control])
                    .disabled(actions?.canJoin != true)
            }
        }
    }
}
