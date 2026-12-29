import SwiftUI

extension VoiceController {
    var microphoneStatus: String {
        connected && call.muted ? "Muted" : status
    }

    var status: String {
        switch call.phase {
        case .interrupted: "Interrupted"
        case .off, .connecting: "Connecting…"
        case .speaking: "Speaking"
        case .listening: call.muted ? "Muted" : "Listening"
        }
    }
}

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

    private var display: VoiceMeter.Display {
        if interrupted {
            return .paused
        }
        if connecting {
            return .connecting
        }
        if speaking {
            return .output
        }
        return call.muted ? .paused : .input
    }

    var body: some View {
        GeometryReader { proxy in
            let width = proxy.size.width
            HStack(spacing: 8) {
                VoiceMeter(display: display)
                    .frame(width: width > 380 ? 76 : width >= 258 ? 46 : 24, height: 24)
                    .accessibilityHidden(true)
                Text(voice.status)
                    .font(.system(size: 13, weight: .medium))
                    .contentTransition(.opacity)
                    .lineLimit(1)
                    .frame(minWidth: width > 340 ? 63 : 0, alignment: .leading)
                    .layoutPriority(1)
                if let connectedAt, width > 340, voice.connected {
                    Text(connectedAt, style: .timer)
                        .monospacedDigit().font(.callout).foregroundStyle(.secondary)
                        .frame(width: 60, alignment: .leading).accessibilityHidden(true)
                }
                Spacer(minLength: 0)
                if interrupted {
                    Button("Rejoin") { voice.call.rejoin() }
                        .buttonStyle(.bordered)
                } else if !connecting {
                    interrupt(wide: width > 435)
                    Button(
                        call.muted ? "Unmute" : "Mute",
                        systemImage: call.muted ? "mic.slash.fill" : "mic",
                    ) { call.toggleMute() }
                        .buttonStyle(VoiceButton(fill: call.muted ? .muted : .plain))
                        .help(call.muted ? "Unmute (⇧⌘M)" : "Mute (⇧⌘M)")
                        .transition(entry)
                }
                Button(
                    interrupted ? "Dismiss" : connecting ? "Cancel connection" : "End Live Voice",
                    systemImage: interrupted || connecting ? "xmark" : "phone.down.fill",
                ) { voice.stop() }
                    .buttonStyle(VoiceButton(fill: voice.connected ? .hangUp : .neutral))
                    .help(interrupted ? "Return to the draft" : connecting ? "Cancel connection (Esc)" :
                        "End Live Voice (⇧⌘E)")
            }
            .animation(.easeOut(duration: 0.14), value: voice.status)
            .animation(.easeOut(duration: 0.13), value: call.muted)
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

    private var entry: AnyTransition {
        reduce ? .opacity : .opacity.combined(with: .scale(scale: 0.92))
    }

    private func interrupt(wide: Bool) -> some View {
        Button { call.interrupt() } label: {
            if wide {
                Text("Interrupt").font(.callout.weight(.medium)).padding(.horizontal, 9)
                    .frame(height: 28).background(.quaternary, in: .capsule)
            } else {
                Image(systemName: "stop.circle").font(.system(size: 17)).frame(width: 30, height: 30)
            }
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Interrupt reply")
        .disabled(!speaking).accessibilityHidden(!speaking)
        .allowsHitTesting(speaking)
        .opacity(speaking ? 1 : 0)
        .help("Interrupt the spoken reply (⌘.)")
    }

    private func announce(_ text: String) {
        AccessibilityNotification.Announcement(text).post()
    }
}

struct VoiceButton: ButtonStyle {
    enum Fill { case plain, neutral, muted, hangUp, primary }
    var fill = Fill.plain
    @Environment(\.accessibilityReduceMotion) private var reduce
    @Environment(\.colorScheme) private var scheme
    private var tint: Color {
        switch fill {
        case .muted: scheme == .dark ? .orange : Color(red: 0.65, green: 0.25, blue: 0.03)
        case .hangUp: .white
        case .primary: Color(nsColor: .textBackgroundColor)
        default: .primary
        }
    }

    private var background: Color {
        switch fill {
        case .neutral: Color.primary.opacity(0.09)
        case .muted: .orange.opacity(0.16)
        case .hangUp: Color(red: 0.87, green: 0.18, blue: 0.18)
        case .primary: Color(nsColor: .labelColor)
        case .plain: Color.primary.opacity(hovered && enabled ? 0.07 : 0)
        }
    }

    @Environment(\.isEnabled) private var enabled
    @State private var hovered = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .labelStyle(.iconOnly)
            .font(.system(size: 15, weight: .medium))
            .foregroundStyle(tint)
            .contentTransition(reduce || fill == .hangUp || fill == .neutral ? .opacity : .symbolEffect(.replace))
            .frame(width: 30, height: 30)
            .background {
                RoundedRectangle(cornerRadius: 9)
                    .fill(background)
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
        case .finishing: "Transcribing…"
        default: "Dictating"
        }
    }

    var body: some View {
        GeometryReader { proxy in
            controls(compact: proxy.size.width < 300)
        }
        .frame(height: 30)
    }

    private func controls(compact: Bool) -> some View {
        HStack(spacing: 7) {
            VoiceMeter(display: voice.stage == .recording ? .input : .connecting)
                .frame(width: compact ? 23 : 40, height: 22).accessibilityHidden(true)
            if compact, voice.stage == .recording, !voice.partial.isEmpty {
                Text(voice.partial).lineLimit(1).truncationMode(.head)
                    .accessibilityLabel("Dictating, \(voice.partial)")
            } else {
                Text(state).fontWeight(.medium).fixedSize()
                if !voice.partial.isEmpty {
                    Text(voice.partial).foregroundStyle(.secondary).lineLimit(1).truncationMode(.head)
                }
            }
            Spacer(minLength: 0)
            Button("Cancel dictation", systemImage: "xmark") { voice.stop() }
                .buttonStyle(VoiceButton()).help("Cancel dictation (Esc)")
                .keyboardShortcut(.cancelAction)
            Button("Finish dictation", systemImage: "checkmark") { voice.finishDictating() }
                .buttonStyle(VoiceButton(fill: .primary)).help("Finish dictation (⇧⌘D)")
                .disabled(voice.stage != .recording)
        }
        .font(.callout)
    }
}
