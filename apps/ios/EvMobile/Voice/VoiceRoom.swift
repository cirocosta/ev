import SwiftUI

/// A conversation by voice, where the composer was: what is being said
/// above, and under it the microphone, the app's strata moving as a wave,
/// and the button that ends it. The composer becomes this and comes back;
/// the session's feed stays the record of what was asked and answered.
struct VoiceRoom: View {
    let live: LiveVoice
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: Space.block) {
            HStack(alignment: .top, spacing: Space.close) {
                words
                    .frame(maxWidth: .infinity, alignment: .leading)
                if let started = live.startedAt {
                    // how long the room has been open, as a call shows it.
                    TimelineView(.periodic(from: started, by: 1)) { context in
                        let seconds = max(0, Int(context.date.timeIntervalSince(started)))
                        Text(String(format: "%d:%02d", seconds / 60, seconds % 60))
                            .font(.caption)
                            .monospacedDigit()
                            .foregroundStyle(Theme.faint)
                    }
                    .accessibilityHidden(true)
                }
            }
            HStack(spacing: Space.block) {
                Button { live.toggleMute() } label: {
                    Image(systemName: live.muted ? "mic.slash.fill" : "mic.fill")
                        .font(.system(size: 17, weight: .medium))
                        .foregroundStyle(live.muted ? Theme.failed : Theme.ink)
                        .contentTransition(reduceMotion ? .identity : .symbolEffect(.replace))
                        .frame(width: 44, height: 44)
                        .background(Theme.fill, in: .circle)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(live.muted ? "Unmute" : "Mute")
                // the wave is the room's pulse; while the session speaks,
                // a tap on it cuts in.
                StrataWave(energy: energy)
                    .frame(height: 44)
                    .contentShape(.rect)
                    .onTapGesture { live.interrupt() }
                    .accessibilityElement()
                    .accessibilityLabel(status)
                    .accessibilityHint(live.phase == .speaking ? "Cuts in" : "")
                    .accessibilityAddTraits(live.phase == .speaking ? .isButton : [])
                    .accessibilityIdentifier("live-voice")
                Button { live.end() } label: {
                    // ends the room as the composer's stop ends a turn:
                    // this is a session, not a phone call.
                    Image(systemName: "xmark")
                        .font(.system(size: 15, weight: .bold))
                        .foregroundStyle(Theme.onAccent)
                        .frame(width: 44, height: 44)
                        .background(Theme.failed, in: .circle)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("End")
            }
        }
        .padding(.horizontal, Space.card)
        .padding(.top, Space.card)
        .padding(.bottom, Space.block)
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
        .sensoryFeedback(.selection, trigger: live.phase)
        .animation(Motion.arrive(reduceMotion), value: live.exchange)
        .modifier(NetworkDictationChoice())
    }

    /// The last of what was said: the person's words quieter, the session's
    /// in full ink as far as they are spoken, and what is heard now.
    @ViewBuilder
    private var words: some View {
        let recent = live.exchange.suffix(3)
        VStack(alignment: .leading, spacing: Space.close) {
            ForEach(recent) { line in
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
            } else if recent.isEmpty || live.phase != .speaking {
                Text(status)
                    .foregroundStyle(Theme.faint)
                    .contentTransition(.opacity)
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
        case .listening: return live.exchange.isEmpty ? "Say something to your session." : "Listening"
        case .working: return "Working"
        case .speaking: return "Speaking"
        }
    }

    /// How lively the wave is: still when muted, slow while the session
    /// works, full while someone speaks.
    private var energy: Double {
        if live.muted {
            return 0.04
        }
        switch live.phase {
        case .off: return 0
        case .listening: return live.heard.isEmpty ? 0.3 : 1
        case .working: return 0.15
        case .speaking: return 0.9
        }
    }
}

/// The room's wave, drawn as the app's mark is: strata, bands of ink and
/// amber lying on one another, each following the same line. At rest they
/// lie nearly flat; as someone speaks the line rises and falls and the
/// bands flow along it. One canvas. Moved by the room's state, not by the
/// microphone's level, which the app does not read; and still for someone
/// who asked for less motion.
struct StrataWave: View {
    /// 0 for still, 1 for full.
    let energy: Double
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Eases between energies, so the wave swells and settles.
    @State private var shown = 0.0

    /// The bands from the top, as in the mark: ink, light amber, amber,
    /// ink; with how thick each is.
    private static let bands: [(color: Color, weight: Double)] = [
        (Theme.ink.opacity(0.16), 1),
        (Color.accentColor.opacity(0.5), 1.2),
        (Color.accentColor, 1.2),
        (Theme.ink.opacity(0.28), 1),
    ]

    var body: some View {
        TimelineView(.animation(paused: reduceMotion || energy == 0)) { context in
            Canvas { canvas, size in
                let t = reduceMotion ? 0 : context.date.timeIntervalSinceReferenceDate
                    .truncatingRemainder(dividingBy: 600)
                let unit = size.height / 9
                let total = Self.bands.reduce(0) { $0 + $1.weight } * unit
                // the one line every band follows, as far from level as
                // the room is lively; a little is kept at rest, so the
                // strata never lie as a plain bar.
                let reach = (0.12 + 0.88 * shown) * (size.height - total) / 2
                let line = { (x: Double) -> Double in
                    let u = x / size.width
                    return (sin(u * 5.2 + t * 1.9) * 0.62 + sin(u * 9.4 - t * 1.3) * 0.38) * reach
                }
                var top = (size.height - total) / 2
                for band in Self.bands {
                    let thick = band.weight * unit
                    var path = Path()
                    let steps = stride(from: 0.0, through: size.width, by: 3)
                    for (i, x) in steps.enumerated() {
                        let point = CGPoint(x: x, y: top + line(x))
                        if i == 0 {
                            path.move(to: point)
                        } else {
                            path.addLine(to: point)
                        }
                    }
                    for x in steps.reversed() {
                        path.addLine(to: CGPoint(x: x, y: top + thick + line(x)))
                    }
                    path.closeSubpath()
                    canvas.fill(path, with: .color(band.color))
                    top += thick
                }
            }
        }
        // the strata thin out toward both ends instead of being cut.
        .mask {
            LinearGradient(
                stops: [
                    .init(color: .clear, location: 0),
                    .init(color: .black, location: 0.12),
                    .init(color: .black, location: 0.88),
                    .init(color: .clear, location: 1),
                ],
                startPoint: .leading, endPoint: .trailing
            )
        }
        .onAppear { shown = energy }
        .onChange(of: energy) { _, new in
            withAnimation(reduceMotion ? nil : .smooth(duration: 0.5)) { shown = new }
        }
        .accessibilityHidden(true)
    }
}
