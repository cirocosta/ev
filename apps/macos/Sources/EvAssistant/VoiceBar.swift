import SwiftUI

struct VoiceBar: View {
    let voice: VoiceController
    @Environment(\.accessibilityReduceMotion) private var reduce
    @State private var connectedAt: Date?
    private var call: LiveCall {
        voice.call
    }

    private var speaking: Bool {
        call.phase == .speaking
    }

    private var interrupted: Bool {
        call.phase == .interrupted
    }

    private var connecting: Bool {
        !voice.connected && !interrupted
    }

    private var title: String {
        if interrupted {
            return "Interrupted"
        }
        if connecting {
            return "Connecting…"
        }
        if speaking {
            return "Speaking"
        }
        return call.muted ? "Muted" : "Listening"
    }

    var body: some View {
        GeometryReader { proxy in
            let width = proxy.size.width
            HStack(spacing: 8) {
                if width >= 258 {
                    VoiceMeter(paused: !voice.connected || call.muted && !speaking)
                        .frame(width: width > 380 ? 84 : 48, height: 24)
                        .accessibilityHidden(true)
                }
                Text(title)
                    .font(.system(size: 13, weight: .medium))
                    .contentTransition(.opacity)
                    .lineLimit(1)
                if let connectedAt, width > 340, voice.connected {
                    Text(connectedAt, style: .timer)
                        .monospacedDigit().font(.callout).foregroundStyle(.secondary)
                        .accessibilityHidden(true)
                }
                Spacer(minLength: 0)
                if interrupted {
                    Button("Rejoin") { voice.call.rejoin() }
                        .buttonStyle(.bordered)
                } else if !connecting {
                    Button("Interrupt reply", systemImage: "hand.raised") { call.interrupt() }
                        .buttonStyle(VoiceButton())
                        .disabled(!speaking)
                        .help("Stop speaking so I can respond")
                    Button(
                        call.muted ? "Unmute" : "Mute",
                        systemImage: call.muted ? "mic.slash.fill" : "mic",
                    ) { call.toggleMute() }
                        .buttonStyle(VoiceButton(selected: call.muted))
                        .help(call.muted ? "Unmute (⇧⌘M)" : "Mute (⇧⌘M)")
                }
                Button(
                    interrupted ? "Dismiss" : connecting ? "Cancel connection" : "End Live Voice",
                    systemImage: interrupted || connecting ? "xmark" : "phone.down.fill",
                ) { voice.stop() }
                    .buttonStyle(VoiceButton(hangUp: voice.connected))
                    .help(interrupted ? "Return to the draft" : connecting ? "Cancel connection" :
                        "End Live Voice (⇧⌘E)")
            }
            .animation(reduce ? nil : .easeOut(duration: 0.13), value: title)
            .frame(width: width, height: 30)
        }
        .frame(height: 30)
        .onChange(of: voice.connected, initial: true) { _, ready in
            connectedAt = ready ? Date.now : nil
            if ready {
                announce("Live Voice connected")
            }
        }
        .onChange(of: call.muted) { _, muted in announce(muted ? "Muted" : "Unmuted") }
        .onChange(of: interrupted) { _, lost in
            if lost {
                announce("Live Voice interrupted")
            }
        }
    }

    private func announce(_ text: String) {
        AccessibilityNotification.Announcement(text).post()
    }
}

struct VoiceButton: ButtonStyle {
    var selected = false
    var hangUp = false
    @Environment(\.isEnabled) private var enabled
    @State private var hovered = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .labelStyle(.iconOnly)
            .font(.system(size: 15, weight: .medium))
            .foregroundStyle(hangUp ? Color.white : .primary)
            .frame(width: 30, height: 30)
            .background {
                RoundedRectangle(cornerRadius: 9)
                    .fill(hangUp ? .red : Color.primary.opacity(selected ? 0.13 : hovered && enabled ? 0.07 : 0))
            }
            .opacity(enabled ? configuration.isPressed ? 0.66 : 1 : 0.33)
            .contentShape(.rect)
            .onHover { hovered = $0 }
    }
}

struct DictationBar: View {
    let voice: VoiceController
    private var state: String {
        switch voice.stage {
        case .preparing: "Preparing…"
        case .finishing: "Finishing…"
        default: "Dictating"
        }
    }

    var body: some View {
        HStack(spacing: 7) {
            VoiceMeter(paused: voice.stage != .recording)
                .frame(width: 40, height: 22).accessibilityHidden(true)
            Text(state).fontWeight(.medium)
            if !voice.partial.isEmpty {
                Text(voice.partial).foregroundStyle(.secondary).lineLimit(1).truncationMode(.head)
            }
            Spacer(minLength: 0)
            Button("Cancel dictation", systemImage: "xmark") { voice.stop() }
                .buttonStyle(VoiceButton()).help("Cancel dictation (Esc)")
                .keyboardShortcut(.cancelAction)
        }
        .font(.callout)
    }
}
