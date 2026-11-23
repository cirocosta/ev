import SwiftUI

/// A conversation by voice, where the composer was: what is being said
/// above, and under it the microphone, a word for what the room is doing,
/// and the way out. Quiet: the one thing that moves is a soft ring around
/// the microphone, which breathes while the room listens and quickens when
/// it hears. The composer becomes this and comes back; the session's feed
/// stays the record of what was asked and answered.
struct VoiceRoom: View {
    let live: LiveVoice
    /// What the session is doing, while it works: in a room with codex the
    /// voice hands work to the session and waits for it, and the room says
    /// so in the session's own words.
    var working: String?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: Space.block) {
            if live.isRoom {
                if !live.said.isEmpty || handoff != nil {
                    conversation
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, Space.tight)
                        .transition(.opacity)
                }
            } else if !live.exchange.isEmpty || !live.heard.isEmpty {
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
        .animation(Motion.arrive(reduceMotion), value: live.said.isEmpty)
        .animation(Motion.arrive(reduceMotion), value: live.said.voice.isEmpty)
        .animation(Motion.arrive(reduceMotion), value: handoff)
        .animation(Motion.arrive(reduceMotion), value: status)
        .modifier(NetworkDictationChoice())
    }

    /// The exchange under way with codex, as it is said: the person's
    /// words quieter, growing as they are recognized; under them the
    /// voice's, each word easing in as it is spoken; and, while the voice
    /// waits on the session, what the session is doing. When all of it is
    /// said it leaves: the thread above is the record.
    private var conversation: some View {
        VStack(alignment: .leading, spacing: Space.close) {
            if !live.said.mine.isEmpty {
                Text(live.said.mine)
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(3, reservesSpace: false)
                    .truncationMode(.head)
                    .contentTransition(.interpolate)
                    .animation(.smooth(duration: 0.2), value: live.said.mine)
            }
            if !live.said.voice.isEmpty {
                RevealText(text: Text(live.said.voice).foregroundStyle(Theme.ink), key: live.said.voice)
                    .lineLimit(5, reservesSpace: false)
                    .truncationMode(.head)
            }
            if let handoff {
                Label(handoff, systemImage: "arrow.turn.down.right")
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(1)
                    .shimmering()
                    .transition(.opacity)
            }
        }
        .font(.subheadline)
        .multilineTextAlignment(.leading)
        .accessibilityElement(children: .combine)
    }

    /// What the session is doing for the voice, while it does it.
    private var handoff: String? {
        guard live.isRoom, let working else { return nil }
        return working.isEmpty ? "Working in the session" : working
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
        case .connecting: return "Connecting"
        case .listening where live.isRoom:
            if handoff != nil {
                return "Working"
            }
            return live.said.isEmpty ? "Say something" : "Listening"
        case .listening:
            if live.repeats, live.heard.isEmpty {
                return "Say that again"
            }
            return live.exchange.isEmpty && live.heard.isEmpty ? "Say something" : "Listening"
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
        case .off, .working, .connecting: return .still
        case .listening where live.isRoom: return .lively
        case .listening: return live.heard.isEmpty ? .calm : .lively
        case .speaking: return .lively
        }
    }
}

/// A soft ring of the accent behind the microphone: the room's breath. It
/// swells slowly while the room listens, and moves with the voice: with the
/// microphone's level as the person speaks, with each word as the session
/// does. Drawn once for every frame the display shows, from a level that
/// nothing observes, so it is as smooth as the screen and redraws nothing
/// else. A steady faint ring for someone who asked for less motion.
struct Breath: View {
    enum Liveliness {
        case still, calm, lively
    }

    let liveliness: Liveliness
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Follows the level between frames: quick to rise, slower to settle.
    @State private var eased = Eased()

    final class Eased {
        var value = 0.0
        var at = 0.0

        func step(toward target: Double, at time: Double) -> Double {
            let dt = min(0.05, max(0, time - at))
            at = time
            // rises within a frame or two, settles over a tenth of a second.
            let rate = target > value ? 38.0 : 9.0
            value += (target - value) * (1 - exp(-dt * rate))
            return value
        }
    }

    var body: some View {
        if reduceMotion || liveliness == .still {
            Circle()
                .fill(Color.accentColor.opacity(liveliness == .still ? 0 : 0.16))
                .scaleEffect(1.16)
                .animation(.smooth(duration: 0.3), value: liveliness)
                .accessibilityHidden(true)
        } else {
            TimelineView(.animation) { context in
                let time = context.date.timeIntervalSinceReferenceDate
                let voice = eased.step(toward: Loudness.shared.value(), at: time)
                // a slow breath of its own, so an open microphone in a
                // quiet room still shows; the voice rides on it.
                let breath = (sin(time * 2 * .pi / 3.2) + 1) / 2
                Circle()
                    .fill(Color.accentColor.opacity(0.10 + 0.05 * breath + 0.22 * voice))
                    .scaleEffect(1.08 + 0.06 * breath + 0.46 * voice)
            }
            .accessibilityHidden(true)
        }
    }
}
