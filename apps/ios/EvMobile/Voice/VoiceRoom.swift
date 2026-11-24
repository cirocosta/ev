import SwiftUI

/// A conversation by voice, held in the composer's row of controls as a
/// call is held in a pill while the phone does other things: the
/// microphone, a word for what the room is doing with the person's words
/// under it, and how long it has run. The field stays above it, so a
/// message can be typed and sent while the room runs. Quiet: the one thing
/// that moves is a soft ring around the microphone, which breathes while
/// the room listens and quickens when it hears. It observes the room on
/// its own, so the room's changes redraw this and not the composer. The
/// session's feed stays the record of what was asked and answered.
struct VoiceRoom: View {
    let live: LiveVoice
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        HStack(spacing: Space.close) {
            Button { live.toggleMute() } label: {
                Image(systemName: live.muted ? "mic.slash.fill" : "mic.fill")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(live.muted ? AnyShapeStyle(Theme.inkDim) : AnyShapeStyle(.tint))
                    .contentTransition(reduceMotion ? .identity : .symbolEffect(.replace))
                    .frame(width: 28, height: 28)
                    .background(Theme.fillStrong, in: .circle)
                    .background { Breath(liveliness: liveliness) }
                    // a finger's reach, past the pill's edge.
                    .frame(width: 44, height: 44)
                    .contentShape(.rect)
                    .padding(.horizontal, -8)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(live.muted ? "Unmute" : "Mute")
            // what the room is doing, in a word, and under it the person's
            // newest words; while the session speaks, a tap here cuts in.
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: Space.item) {
                    Text(status)
                        .font(.caption.weight(.semibold))
                        .contentTransition(.opacity)
                    if let started = live.startedAt {
                        // how long the room has been open.
                        TimelineView(.periodic(from: started, by: 1)) { context in
                            let seconds = max(0, Int(context.date.timeIntervalSince(started)))
                            Text(String(format: "%d:%02d", seconds / 60, seconds % 60))
                                .font(.caption)
                                .monospacedDigit()
                                .foregroundStyle(Theme.inkDim)
                        }
                        .accessibilityHidden(true)
                    }
                }
                if let words {
                    Text(words)
                        .font(.caption)
                        .foregroundStyle(Theme.inkDim)
                        .truncationMode(.head)
                        .transition(.opacity)
                }
            }
            .lineLimit(1)
            .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(.rect)
            .onTapGesture { live.interrupt() }
            .accessibilityElement(children: .combine)
            .accessibilityHint(live.phase == .speaking ? "Cuts in" : "")
            .accessibilityAddTraits(live.phase == .speaking ? .isButton : [])
            .accessibilityIdentifier("live-voice")
        }
        .padding(.leading, Space.item)
        .padding(.trailing, Space.block)
        .frame(height: 38)
        .background(Theme.fill, in: .capsule)
        .sensoryFeedback(.selection, trigger: live.phase)
        .animation(Motion.arrive(reduceMotion), value: words == nil)
        .animation(Motion.arrive(reduceMotion), value: status)
        .modifier(NetworkDictationChoice())
    }

    /// The person's own words: in a room with codex, those of the exchange
    /// under way, as they are recognized; else what is heard now, or their
    /// last line. Never the session's: its answer is a message in the feed.
    private var words: String? {
        let words = live.isRoom ? live.said.mine : LiveVoice.mine(of: live.exchange, heard: live.heard)
        return words?.isEmpty == false ? words : nil
    }

    private var status: String {
        Self.status(
            live.phase, muted: live.muted, room: live.isRoom,
            quiet: live.isRoom ? live.said.isEmpty : live.exchange.isEmpty && live.heard.isEmpty,
            repeats: live.repeats && live.heard.isEmpty
        )
    }

    /// What the room is doing, in a word. The room's own state only: what
    /// the session does meanwhile is told in the feed, so a turn that
    /// starts or ends changes nothing here. `quiet`: nothing was said yet.
    nonisolated static func status(
        _ phase: LiveVoice.Phase, muted: Bool, room: Bool, quiet: Bool, repeats: Bool = false
    ) -> String {
        if muted {
            return "Muted"
        }
        switch phase {
        case .off: return ""
        case .connecting: return "Connecting"
        case .listening where !room && repeats: return "Say that again"
        case .listening: return quiet ? "Say something" : "Listening"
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

/// The way out of a conversation by voice, where the composer's microphone
/// is while one runs: plain, and red as a call's end. Leaving is not a
/// thing to warn about.
struct EndLiveVoice: View {
    let live: LiveVoice

    var body: some View {
        Button { live.end() } label: {
            Image(systemName: "xmark")
                .font(.system(size: 13, weight: .bold))
                .foregroundStyle(.white)
                .frame(width: 32, height: 32)
                .background(.red, in: .circle)
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("End Live Voice")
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
