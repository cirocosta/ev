import os
import SwiftUI

// MARK: streamed text

/// Text that grows token by token, each new glyph easing in from a light
/// blur instead of popping in. Only frames where something is still fading
/// are drawn; between tokens the timeline rests.
struct RevealText: View {
    let text: Text
    /// Changes whenever the text grows; any equatable stand-in for it.
    let key: String

    @State private var arrivals = Arrivals()
    @State private var live = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        if reduceMotion {
            text
        } else {
            TimelineView(.animation(paused: !live)) { context in
                text.textRenderer(Reveal(now: context.date.timeIntervalSinceReferenceDate, arrivals: arrivals))
            }
            .task(id: key) {
                live = true
                try? await Task.sleep(for: .seconds(Reveal.duration + Reveal.spread + 0.1))
                if !Task.isCancelled {
                    live = false
                }
            }
        }
    }
}

/// When each glyph of a growing text first appeared, by its order in the
/// text: stable across line wraps, which move glyphs but never reorder them.
final class Arrivals: @unchecked Sendable {
    private let times = OSAllocatedUnfairLock(initialState: [Double]())

    /// The arrival of glyph `index` in a layout of `total` glyphs. Glyphs
    /// that arrive together, as a chunk of tokens does, are staggered in
    /// reading order, so a chunk sweeps in rather than blurring as a block.
    func time(of index: Int, total: Int) -> Double {
        times.withLock { times in
            if total > times.count {
                let now = Date.timeIntervalSinceReferenceDate
                let fresh = total - times.count
                let step = min(0.006, Reveal.spread / Double(fresh))
                times.append(contentsOf: (0 ..< fresh).map { now + Double($0) * step })
            }
            return index < times.count ? times[index] : 0
        }
    }
}

struct Reveal: TextRenderer {
    static let duration = 0.3
    /// The longest a chunk takes to start sweeping in, however large.
    static let spread = 0.2
    /// The frame's time; glyphs newer than it wait, invisible, for the next.
    var now: Double
    let arrivals: Arrivals

    /// room for the blur and lift of fresh glyphs.
    var displayPadding: EdgeInsets {
        EdgeInsets(top: 4, leading: 4, bottom: 4, trailing: 4)
    }

    func draw(layout: Text.Layout, in ctx: inout GraphicsContext) {
        let total = layout.reduce(0) { $0 + $1.reduce(0) { $0 + $1.count } }
        var index = 0
        for line in layout {
            let count = line.reduce(0) { $0 + $1.count }
            // settled lines, nearly all of them, draw whole.
            if progress(of: index + count - 1, total: total) >= 1 {
                ctx.draw(line)
                index += count
                continue
            }
            for run in line {
                for slice in run {
                    let p = progress(of: index, total: total)
                    index += 1
                    if p >= 1 {
                        ctx.draw(slice)
                        continue
                    }
                    guard p > 0 else { continue }
                    // ease out: quick to appear, gentle to settle.
                    let e = 1 - (1 - p) * (1 - p)
                    var glyph = ctx
                    glyph.opacity = e
                    glyph.addFilter(.blur(radius: (1 - e) * 1.2))
                    glyph.translateBy(x: 0, y: (1 - e) * 1.5)
                    glyph.draw(slice)
                }
            }
        }
    }

    private func progress(of index: Int, total: Int) -> Double {
        guard index >= 0 else { return 1 }
        return min(1, max(0, (now - arrivals.time(of: index, total: total)) / Self.duration))
    }
}

// MARK: working

extension View {
    /// A slow sweep of light across the view, for work in progress: alive
    /// without asking for attention. Still, at reduced strength, when Reduce
    /// Motion is on.
    func shimmering() -> some View {
        modifier(Shimmer())
    }
}

private struct Shimmer: ViewModifier {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        if reduceMotion {
            content.opacity(0.6)
        } else {
            TimelineView(.animation) { context in
                // a small, wrapping time keeps float precision on the gpu;
                // 960 s is a whole number of 2.4 s sweeps, so the wrap is seamless.
                let t = context.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 960)
                content.colorEffect(ShaderLibrary.shimmer(.boundingRect, .float(t)))
            }
        }
    }
}
