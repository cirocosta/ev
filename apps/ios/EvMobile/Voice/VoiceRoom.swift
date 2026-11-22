import SwiftUI

/// A conversation by voice, where the composer was: what is being said
/// above, and under it the microphone, a word for what the room is doing,
/// and the way out. Quiet: the one thing that moves is a soft ring around
/// the microphone, which breathes while the room listens and quickens when
/// it hears. The composer becomes this and comes back; the session's feed
/// stays the record of what was asked and answered.
struct VoiceRoom: View {
    let live: LiveVoice
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: Space.block) {
            if !live.exchange.isEmpty || !live.heard.isEmpty {
                words
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, Space.tight)
                    .transition(.opacity)
            }
            HStack(spacing: Space.block) {
                Button { live.toggleMute() } label: {
                    Image(systemName: live.muted ? "mic.slash" : "mic.fill")
                        .font(.system(size: 17, weight: .medium))
                        .foregroundStyle(live.muted ? Theme.inkDim : Theme.ink)
                        .contentTransition(reduceMotion ? .identity : .symbolEffect(.replace))
                        .frame(width: 44, height: 44)
                        .background(Theme.fill, in: .circle)
                        .background { Breath(liveliness: liveliness) }
                }
                .buttonStyle(.plain)
                .accessibilityLabel(live.muted ? "Unmute" : "Mute")
                // what the room is doing, in a word; while the session
                // speaks, a tap here cuts in.
                Text(status)
                    .font(.subheadline)
                    .foregroundStyle(Theme.inkDim)
                    .contentTransition(.opacity)
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                    .contentShape(.rect)
                    .onTapGesture { live.interrupt() }
                    .accessibilityHint(live.phase == .speaking ? "Cuts in" : "")
                    .accessibilityAddTraits(live.phase == .speaking ? .isButton : [])
                    .accessibilityIdentifier("live-voice")
                if let started = live.startedAt {
                    // how long the room has been open.
                    TimelineView(.periodic(from: started, by: 1)) { context in
                        let seconds = max(0, Int(context.date.timeIntervalSince(started)))
                        Text(String(format: "%d:%02d", seconds / 60, seconds % 60))
                            .font(.footnote)
                            .monospacedDigit()
                            .foregroundStyle(Theme.faint)
                    }
                    .accessibilityHidden(true)
                }
                // the way out is plain: leaving a conversation is not a
                // thing to warn about.
                Button { live.end() } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(Theme.inkDim)
                        .frame(width: 44, height: 44)
                        .background(Theme.fill, in: .circle)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("End")
            }
        }
        .padding(Space.block)
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
        .sensoryFeedback(.selection, trigger: live.phase)
        .animation(Motion.arrive(reduceMotion), value: live.exchange)
        .animation(Motion.arrive(reduceMotion), value: status)
        .modifier(NetworkDictationChoice())
    }

    /// The last of what was said: the person's words quieter, the session's
    /// in full ink as far as they are spoken, and what is heard now.
    private var words: some View {
        VStack(alignment: .leading, spacing: Space.close) {
            ForEach(live.exchange.suffix(2)) { line in
                if line.mine {
                    Text(line.text).foregroundStyle(Theme.inkDim)
                } else if line.id == live.exchange.last?.id, live.phase == .speaking {
                    Text(said(line.text, upTo: live.spoken))
                } else {
                    Text(line.text).foregroundStyle(Theme.ink)
                }
            }
            if live.phase == .listening, !live.heard.isEmpty {
                Text(live.heard).foregroundStyle(Theme.inkDim)
            }
        }
        .font(.subheadline)
        .lineLimit(4)
        .multilineTextAlignment(.leading)
    }

    /// An answer with the part already spoken in ink and the rest faint.
    private func said(_ text: String, upTo count: Int) -> AttributedString {
        var out = AttributedString(text)
        out.foregroundColor = Theme.faint
        let end = out.characters.index(out.startIndex, offsetBy: min(max(count, 0), out.characters.count))
        out[out.startIndex ..< end].foregroundColor = Theme.ink
        return out
    }

    private var status: String {
        if live.muted {
            return "Muted"
        }
        switch live.phase {
        case .off: return ""
        case .listening: return live.exchange.isEmpty && live.heard.isEmpty ? "Say something" : "Listening"
        case .working: return "Working"
        case .speaking: return "Speaking"
        }
    }

    /// How alive the ring is: gone when muted or while the session works,
    /// slow while the room listens, quicker when it hears or speaks.
    private var liveliness: Breath.Liveliness {
        if live.muted {
            return .still
        }
        switch live.phase {
        case .off, .working: return .still
        case .listening: return live.heard.isEmpty ? .calm : .lively
        case .speaking: return .lively
        }
    }
}

/// A soft ring of the accent behind the microphone that swells and fades:
/// the room's breath. It says the microphone is open without asking to be
/// looked at. A steady faint ring for someone who asked for less motion.
struct Breath: View {
    enum Liveliness {
        case still, calm, lively
    }

    let liveliness: Liveliness
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var out = false

    var body: some View {
        let lively = liveliness == .lively
        Circle()
            .fill(Color.accentColor.opacity(liveliness == .still ? 0 : out ? 0.06 : 0.22))
            .scaleEffect(liveliness == .still ? 1 : out ? (lively ? 1.42 : 1.26) : 1.04)
            .animation(
                reduceMotion || liveliness == .still
                    ? .smooth(duration: 0.3)
                    : .easeInOut(duration: lively ? 0.7 : 1.8).repeatForever(autoreverses: true),
                value: out
            )
            .animation(.smooth(duration: 0.3), value: liveliness)
            // started anew with each change, so the pace follows the room.
            .task(id: liveliness) {
                out = false
                if !reduceMotion, liveliness != .still {
                    out = true
                }
            }
            .accessibilityHidden(true)
    }
}
