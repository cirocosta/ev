import SwiftUI

/// A conversation by voice, where the composer was: what is being said
/// above, and under it the microphone, a wave that moves with the room,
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
                DotWave(energy: energy)
                    .frame(height: 44)
                    .contentShape(.rect)
                    .onTapGesture { live.interrupt() }
                    .accessibilityElement()
                    .accessibilityLabel(status)
                    .accessibilityHint(live.phase == .speaking ? "Cuts in" : "")
                    .accessibilityAddTraits(live.phase == .speaking ? .isButton : [])
                    .accessibilityIdentifier("live-voice")
                Button { live.end() } label: {
                    Image(systemName: "phone.down.fill")
                        .font(.system(size: 17, weight: .semibold))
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

/// A wave drawn in dots: a band of them brightens where the wave passes.
/// It is drawn, not laid out: one canvas however many dots. Moved by the
/// room's state, not by the microphone's level, which the app does not
/// read; and still for someone who asked for less motion.
struct DotWave: View {
    /// 0 for still, 1 for full.
    let energy: Double
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Eases between energies, so the wave swells and settles.
    @State private var shown = 0.0

    var body: some View {
        TimelineView(.animation(paused: reduceMotion || energy == 0)) { context in
            Canvas { canvas, size in
                let t = reduceMotion ? 0 : context.date.timeIntervalSinceReferenceDate
                    .truncatingRemainder(dividingBy: 600)
                let step = 5.0
                let columns = Int(size.width / step)
                let rows = Int(size.height / step)
                let middle = size.height / 2
                for c in 0 ..< columns {
                    let x = Double(c) / Double(max(columns - 1, 1))
                    // two waves of different lengths, so it never repeats
                    // plainly; quieter at the ends.
                    let fade = sin(x * .pi)
                    let wave = sin(x * 9 + t * 2.4) * 0.6 + sin(x * 17 - t * 1.7) * 0.4
                    let y = middle + wave * shown * fade * (size.height * 0.36)
                    for r in 0 ..< rows {
                        let py = (Double(r) + 0.5) * step
                        let near = max(0, 1 - abs(py - y) / (step * 1.6))
                        let alpha = near * (0.25 + 0.75 * fade)
                        guard alpha > 0.03 else { continue }
                        let dot = CGRect(x: (Double(c) + 0.5) * step - 1.1, y: py - 1.1, width: 2.2, height: 2.2)
                        canvas.fill(Path(ellipseIn: dot), with: .color(Theme.ink.opacity(alpha)))
                    }
                }
            }
        }
        .onAppear { shown = energy }
        .onChange(of: energy) { _, new in
            withAnimation(reduceMotion ? nil : .smooth(duration: 0.5)) { shown = new }
        }
        .accessibilityHidden(true)
    }
}
