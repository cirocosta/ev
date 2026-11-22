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
    /// Bumps each time a draw finds glyphs it has not seen.
    @State private var fresh = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        if reduceMotion {
            text
        } else {
            TimelineView(.animation(paused: !live)) { context in
                text.textRenderer(Reveal(now: context.date.timeIntervalSinceReferenceDate, arrivals: arrivals))
            }
            // the frames run from the draw that first sees new glyphs, not
            // from the change of the text: a row off screen is drawn later,
            // and glyphs stamped on a clock that already ran out would
            // have no frame left to appear in.
            .onAppear {
                arrivals.wake = { fresh += 1 }
                // text that was whole at its first draw arrived before
                // anyone could be woken.
                if arrivals.unsettled {
                    fresh += 1
                }
            }
            .task(id: fresh) {
                guard fresh > 0 else { return }
                live = true
                try? await Task.sleep(for: .seconds(Reveal.duration + Reveal.spread + 0.1))
                if !Task.isCancelled {
                    live = false
                }
            }
        }
    }
}

/// When the glyphs of a growing text first appeared, by their order in
/// the text: stable across line wraps, which move glyphs but never reorder
/// them. Kept as a few ranges, since glyphs arrive in chunks, and read
/// once per draw.
final class Arrivals: @unchecked Sendable {
    /// Glyphs that arrived together, staggered in reading order so a chunk
    /// sweeps in rather than blurring as a block.
    struct Chunk {
        var start: Int
        var count: Int
        var time: Double
        var step: Double

        var settles: Double {
            time + Double(count - 1) * step + Reveal.duration
        }
    }

    /// What one draw needs: the glyphs that are done, and those arriving.
    struct Snapshot {
        var settled: Int
        var chunks: [Chunk]

        /// How far glyph `index` is into its fade, 0 to 1.
        func progress(of index: Int, at now: Double) -> Double {
            guard index >= settled else { return 1 }
            for chunk in chunks where index < chunk.start + chunk.count {
                let arrived = chunk.time + Double(index - chunk.start) * chunk.step
                return min(1, max(0, (now - arrived) / Reveal.duration))
            }
            return 1
        }
    }

    private struct State {
        var settled = 0
        var total = 0
        var chunks: [Chunk] = []
    }

    private let state = OSAllocatedUnfairLock(initialState: State())
    /// Called on the main actor when a draw finds new glyphs. Set once,
    /// before any draw.
    var wake: (@MainActor () -> Void)?

    /// The glyphs that may be on their way in at once. Each is drawn by
    /// itself while it fades, so a burst of text, or a steady stream of
    /// small chunks that outruns the fades, would have hundreds drawn so.
    /// What is over the bound is the oldest, nearest to done: it is shown
    /// at once. Nothing waits to be shown.
    static let budget = 160

    private static func bound(_ state: inout State) {
        let floor = state.total - budget
        guard floor > state.settled else { return }
        state.settled = floor
        state.chunks = state.chunks.compactMap { chunk in
            let end = chunk.start + chunk.count
            guard end > floor else { return nil }
            guard chunk.start < floor else { return chunk }
            // the part still fading keeps the times it had.
            var rest = chunk
            let cut = floor - chunk.start
            rest.time += Double(cut) * chunk.step
            rest.start = floor
            rest.count -= cut
            return rest
        }
    }

    /// The glyphs still on their way in.
    var fading: Int {
        state.withLock { $0.total - $0.settled }
    }

    /// Glyphs are still on their way in.
    var unsettled: Bool {
        state.withLock { !$0.chunks.isEmpty }
    }

    /// Notes any glyphs beyond those seen, forgets chunks that are done,
    /// and returns what is left: one lock for a whole draw.
    func snapshot(
        total: Int, at now: Double, arrived: Double = Date.timeIntervalSinceReferenceDate
    ) -> Snapshot {
        let (snapshot, grew) = state.withLock { state -> (Snapshot, Bool) in
            var grew = false
            if total > state.total {
                let count = total - state.total
                state.chunks.append(Chunk(
                    start: state.total, count: count,
                    // the wall clock, not the frame's: a paused timeline
                    // hands out the time of its last frame.
                    time: arrived,
                    step: min(0.006, Reveal.spread / Double(count))
                ))
                state.total = total
                grew = true
                Self.bound(&state)
            }
            while let first = state.chunks.first, first.settles <= now {
                state.settled = first.start + first.count
                state.chunks.removeFirst()
            }
            return (Snapshot(settled: state.settled, chunks: state.chunks), grew)
        }
        if grew, let wake {
            Task { @MainActor in wake() }
        }
        return snapshot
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
        let arrived = arrivals.snapshot(total: total, at: now)
        var index = 0
        for line in layout {
            let count = line.reduce(0) { $0 + $1.count }
            // settled lines, nearly all of them, draw whole.
            if index + count <= arrived.settled {
                ctx.draw(line)
                index += count
                continue
            }
            for run in line {
                for slice in run {
                    let p = arrived.progress(of: index, at: now)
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
                    // each filter is a pass off screen for one glyph: a
                    // blur too small to see is not worth one, and that
                    // is the second half of every glyph's fade.
                    let blur = (1 - e) * 1.2
                    if blur > 0.3 {
                        glyph.addFilter(.blur(radius: blur))
                    }
                    glyph.translateBy(x: 0, y: (1 - e) * 1.5)
                    glyph.draw(slice)
                }
            }
        }
    }
}

// MARK: working

extension View {
    /// A slow sweep of light across the view, for work in progress: alive
    /// without asking for attention. Still, at reduced strength, when Reduce
    /// Motion is on.
    func shimmering(_ active: Bool = true) -> some View {
        modifier(Shimmer(active: active))
    }
}

private struct Shimmer: ViewModifier {
    /// Off, the view is drawn as it is and no frames run; the view keeps
    /// its identity either way.
    var active = true
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        if reduceMotion {
            content.opacity(active ? 0.6 : 1)
        } else {
            TimelineView(.animation(paused: !active)) { context in
                // a small, wrapping time keeps float precision on the gpu;
                // 960 s is a whole number of 2.4 s sweeps, so the wrap is seamless.
                let t = context.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 960)
                content.colorEffect(ShaderLibrary.shimmer(.boundingRect, .float(t)), isEnabled: active)
            }
        }
    }
}
