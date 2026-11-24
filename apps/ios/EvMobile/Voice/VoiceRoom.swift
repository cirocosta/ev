import SwiftUI

/// A conversation by voice, shown only by the composer's microphone: in
/// the accent, with a soft ring that breathes while the room listens and
/// moves with the voice, the person's as they speak and the session's as
/// it answers. Nothing else joins the composer; the feed is the record of
/// what was said. A tap ends the conversation; holding it offers mute,
/// and cutting in while the session speaks. When a call or another app
/// took the sound, the room is over: the microphone dims, a tap joins
/// again, and holding offers to end instead. It observes the room on its
/// own, so the room's changes redraw this and not the composer.
struct VoiceRoom: View {
    let live: LiveVoice
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Menu {
            if interrupted {
                Button("Rejoin", systemImage: "arrow.clockwise") { live.rejoin() }
            } else {
                if live.phase == .speaking {
                    Button("Cut In", systemImage: "hand.raised") { live.interrupt() }
                }
                Button(live.muted ? "Unmute" : "Mute", systemImage: live.muted ? "mic" : "mic.slash") {
                    live.toggleMute()
                }
            }
            Button("End Live Voice", systemImage: "xmark", role: .destructive) { live.end() }
        } label: {
            Image(systemName: interrupted ? "mic.badge.xmark" : live.muted ? "mic.slash.fill" : "mic.fill")
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(
                    interrupted || live.muted ? AnyShapeStyle(Theme.inkDim) : AnyShapeStyle(.tint)
                )
                .contentTransition(reduceMotion ? .identity : .symbolEffect(.replace))
                .frame(width: 32, height: 32)
                .background { Breath(liveliness: liveliness) }
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        } primaryAction: {
            interrupted ? live.rejoin() : live.end()
        }
        .buttonStyle(.plain)
        .sensoryFeedback(trigger: live.phase) { _, now in now == .interrupted ? .warning : .selection }
        .accessibilityLabel("Live Voice")
        .accessibilityValue(status)
        .accessibilityHint(interrupted ? "Joins again. Hold for more." : "Ends the conversation. Hold for more.")
        .accessibilityIdentifier("live-voice")
        .modifier(NetworkDictationChoice())
    }

    private var interrupted: Bool {
        live.phase == .interrupted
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
        if muted, phase != .interrupted {
            return "Muted"
        }
        switch phase {
        case .off: return ""
        case .connecting: return "Connecting"
        case .listening where !room && repeats: return "Say that again"
        case .listening: return quiet ? "Say something" : "Listening"
        case .working: return "Working"
        case .speaking: return "Speaking"
        case .interrupted: return "Interrupted"
        }
    }

    /// How alive the ring is: gone when muted or while the session works,
    /// slow while the room listens, quicker when it hears or speaks.
    private var liveliness: Breath.Liveliness {
        if live.muted {
            return .still
        }
        switch live.phase {
        case .off, .working, .connecting, .interrupted: return .still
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
