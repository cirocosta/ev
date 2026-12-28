import EvVoice
import SwiftUI

/// Sample the envelope in time, not in display frames. Interpolate between
/// samples so the trace moves at the same speed on both 60 and 120 Hz displays.
struct LevelHistory {
    private static let frequency = 30.0
    private static let size = 24
    private var levels = [Double](repeating: 0, count: size)
    private var latest = 0
    private var tick: Int?
    private var fraction = 0.0

    mutating func append(_ value: Double, at time: Double) {
        let now = time * Self.frequency
        let step = Int(now)
        let elapsed = min(Self.size, max(0, step - (tick ?? step - 1)))
        for _ in 0 ..< elapsed {
            latest = (latest + 1) % Self.size
            levels[latest] = 0
        }
        levels[latest] = max(levels[latest], value)
        fraction = now - Double(step)
        tick = step
    }

    func sample(_ age: Int) -> Double {
        let index = (latest + Self.size - age) % Self.size
        let previous = levels[(index + Self.size - 1) % Self.size]
        return previous + fraction * (levels[index] - previous)
    }
}

/// Only this layer ticks. In particular, a microphone sample cannot
/// invalidate the transcript, the composer or even the elapsed timer.
struct VoiceMeter: NSViewRepresentable {
    @Environment(\.accessibilityReduceMotion) private var reduce
    var paused = false

    func makeNSView(context _: Context) -> Meter {
        Meter(frame: .zero)
    }

    func updateNSView(_ meter: Meter, context _: Context) {
        meter.configure(paused: paused, reduce: reduce)
    }

    static func dismantleNSView(_ meter: Meter, coordinator _: ()) {
        meter.detach()
    }

    final class Meter: NSView {
        private var link: CADisplayLink?
        private var history = LevelHistory()
        private var paused = true
        private var reduce = false
        private let trace = CAShapeLayer()

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            detach()
            guard window != nil else { return }
            wantsLayer = true
            trace.lineCap = .round
            trace.lineWidth = 2.5
            layer?.addSublayer(trace)
            let clock = displayLink(target: self, selector: #selector(tick))
            link = clock
            updateClock()
            clock.add(to: .main, forMode: .common)
        }

        override func viewDidChangeEffectiveAppearance() {
            super.viewDidChangeEffectiveAppearance()
            tick()
        }

        override func layout() {
            super.layout()
            trace.frame = bounds
            tick()
        }

        func detach() {
            link?.invalidate()
            link = nil
        }

        func configure(paused: Bool, reduce: Bool) {
            guard self.paused != paused || self.reduce != reduce else { return }
            self.paused = paused
            self.reduce = reduce
            history = LevelHistory()
            updateClock()
        }

        private func updateClock() {
            link?.isPaused = paused
            link?.preferredFrameRateRange = reduce ? .init(minimum: 1, maximum: 4, preferred: 4) : .default
            tick()
        }

        @objc private func tick() {
            guard bounds.width > 0, bounds.height > 0 else { return }
            let now = CACurrentMediaTime()
            let level = paused ? 0 : Loudness.shared.value(at: now)
            history.append(level, at: now)
            let path = CGMutablePath()
            let count = min(22, max(1, Int(bounds.width / 4.5)))
            let width = bounds.width / CGFloat(count)
            for i in 0 ..< count {
                let x = width * (Double(i) + 0.5)
                let amplitude = reduce ? level : history.sample(count - 1 - i)
                let y = 0.45 + amplitude * (bounds.height * 0.44 - 0.45)
                path.move(to: CGPoint(x: x, y: bounds.midY - y))
                path.addLine(to: CGPoint(x: x, y: bounds.midY + y))
            }
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            let dark = effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
            let color = dark ? NSColor(red: 0.96, green: 0.74, blue: 0.43, alpha: 1)
                : NSColor(red: 0.62, green: 0.40, blue: 0.16, alpha: 1)
            trace.strokeColor = paused ? NSColor.secondaryLabelColor.cgColor : color.cgColor
            trace.path = path
            CATransaction.commit()
        }
    }
}
