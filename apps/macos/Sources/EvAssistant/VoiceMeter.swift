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
    enum Display {
        case connecting, input, output, paused
    }

    let display: Display

    func makeNSView(context _: Context) -> Meter {
        Meter(frame: .zero)
    }

    func updateNSView(_ meter: Meter, context _: Context) {
        meter.configure(display: display, reduce: reduce)
    }

    static func dismantleNSView(_ meter: Meter, coordinator _: ()) {
        meter.detach()
    }

    final class Meter: NSView {
        private(set) var link: CADisplayLink?
        var input = MacSound.inputLevel
        var inputTint: NSColor = .controlAccentColor
        private var history = LevelHistory()
        private var mode = Display.paused
        private var quietSince: CFTimeInterval?
        private var reduce = false
        private var visible = false
        /// Let AppKit batch samples with the rest of the frame. Only the
        /// explicit transitions between microphone states should animate.
        private let trace: CAShapeLayer = {
            let layer = CAShapeLayer()
            layer.actions = ["path": NSNull(), "strokeColor": NSNull(), "bounds": NSNull(), "position": NSNull()]
            return layer
        }()

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            detach()
            guard let window else { return }
            NotificationCenter.default.addObserver(
                self, selector: #selector(visibilityChanged(_:)),
                name: NSWindow.didChangeOcclusionStateNotification, object: window,
            )
            visible = window.occlusionState.contains(.visible)
            wantsLayer = true
            trace.lineCap = .round
            trace.lineWidth = 2.5
            layer?.addSublayer(trace)
            let clock = displayLink(target: self, selector: #selector(tick))
            link = clock
            updateClock()
            clock.add(to: .main, forMode: .common)
        }

        /// An inactive window can still be visible beside another app.
        @objc private func visibilityChanged(_: Notification) {
            let showing = window?.occlusionState.contains(.visible) == true
            guard showing != visible else { return }
            visible = showing
            updateClock()
        }

        override func viewDidChangeEffectiveAppearance() {
            super.viewDidChangeEffectiveAppearance()
            color(animated: false)
        }

        override func layout() {
            super.layout()
            trace.frame = bounds
            quietSince = nil
            tick()
        }

        func detach() {
            NotificationCenter.default.removeObserver(
                self,
                name: NSWindow.didChangeOcclusionStateNotification,
                object: nil,
            )
            visible = false
            input.remove(self)
            link?.invalidate()
            link = nil
        }

        func resumeInput() {
            guard visible, mode == .input, let link else { return }
            quietSince = nil
            link.isPaused = false
            tick()
        }

        func configure(display: Display, reduce: Bool) {
            guard mode != display || self.reduce != reduce else { return }
            mode = display
            self.reduce = reduce
            updateClock()
        }

        private func updateClock() {
            input.remove(self)
            guard visible else {
                link?.isPaused = true
                return
            }
            history = LevelHistory()
            quietSince = nil
            link?.isPaused = mode == .paused || reduce && mode == .connecting
            link?.preferredFrameRateRange = reduce ? .init(minimum: 1, maximum: 4, preferred: 4) : .default
            color(animated: !reduce)
            let previous = trace.path
            tick()
            if !reduce, let previous, mode == .paused {
                let fade = CABasicAnimation(keyPath: "path")
                fade.duration = 0.15
                fade.fromValue = previous
                trace.add(fade, forKey: "silence")
            } else {
                trace.removeAnimation(forKey: "silence")
            }
        }

        private func color(animated: Bool) {
            let dark = effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
            let tint: NSColor = switch mode {
            case .output where dark: NSColor(red: 0.96, green: 0.74, blue: 0.43, alpha: 1)
            case .output: NSColor(red: 0.62, green: 0.40, blue: 0.16, alpha: 1)
            case .input: inputTint
            case .paused, .connecting: .secondaryLabelColor
            }
            if animated, let previous = trace.strokeColor {
                let fade = CABasicAnimation(keyPath: "strokeColor")
                fade.duration = 0.15
                fade.fromValue = previous
                trace.add(fade, forKey: "tint")
            }
            effectiveAppearance.performAsCurrentDrawingAppearance {
                trace.strokeColor = tint.cgColor
            }
        }

        @objc private func tick() {
            draw(at: CACurrentMediaTime())
        }

        func draw(at now: CFTimeInterval) {
            guard visible, bounds.width > 0, bounds.height > 0 else { return }
            let level: Double = switch mode {
            case .output: Loudness.shared.value(at: now)
            case .input: input.value(at: now)
            default: 0
            }
            // Leave the resting shape in place after the last bar rolls off.
            if mode != .connecting, level < InputLevel.quiet {
                if let quietSince, now - quietSince > 0.85 {
                    if mode == .input {
                        // An occluded window can miss the entire roll-off.
                        history = LevelHistory()
                        plot(0, at: now)
                        input.pause(self, at: now)
                    }
                    return
                }
                if quietSince == nil {
                    quietSince = now
                }
            } else {
                quietSince = nil
            }
            plot(level, at: now)
        }

        private func plot(_ level: Double, at now: CFTimeInterval) {
            history.append(level, at: now)
            let path = CGMutablePath()
            let count = min(22, max(1, Int(bounds.width / 4.5)))
            let width = bounds.width / CGFloat(count)
            for i in 0 ..< count {
                let x = width * (Double(i) + 0.5)
                let amplitude = reduce ? level : history.sample(count - 1 - i)
                let base = restingHeight(x / bounds.width, at: now)
                let y = base + amplitude * (bounds.height * 0.44 - base)
                path.move(to: CGPoint(x: x, y: bounds.midY - y))
                path.addLine(to: CGPoint(x: x, y: bounds.midY + y))
            }
            trace.path = path
        }

        private func restingHeight(_ x: Double, at time: Double) -> Double {
            switch mode {
            case .paused: 0.3
            case .connecting:
                reduce ? 1.5 : 0.5 + 4 * pow(0.5 + 0.5 * cos((x - time / 1.2) * 2 * .pi), 3)
            case .input, .output:
                0.6 + 1.9 * pow(sin(x * 2 * .pi), 2)
            }
        }
    }
}
