import Observation
import QuartzCore
import SwiftUI

/// Times the display link's callbacks on the main run loop, for
/// measurement runs (`EV_FRAMES=1`). A callback is late when the gap since
/// the previous one is well over the display's interval: the main thread
/// was busy when it should have produced a frame, which is what a person
/// sees as a hitch.
///
/// This is callback timing, not the frames Core Animation presented, and
/// so not Instruments' hitch time: it sees work on the main thread and
/// misses hitches of the render server. XCTest's scrolling metric on a
/// device measures presentation. The totals only grow, so a test reads
/// them before and after what it measures.
@MainActor @Observable
final class FrameMeter: NSObject {
    static let enabled = ProcessInfo.processInfo.environment["EV_FRAMES"] != nil
    /// In a measurement run the feed scrolls itself: a test that drags it
    /// probes the app between drags, and those probes show up as hitches.
    static let scrollsItself = ["scroll", "control"].contains(ProcessInfo.processInfo.environment["EV_FRAMES"])
    /// The control for a scroll measurement: the same scroll over rows of
    /// plain text. What it loses is the floor of the machine and of the
    /// frameworks, not of this app's rows.
    static let control = ProcessInfo.processInfo.environment["EV_FRAMES"] == "control"
    /// Or it measures itself while an answer streams in.
    static let watchesStream = ProcessInfo.processInfo.environment["EV_FRAMES"]?.hasPrefix("stream") == true
    /// Skips the first answer of the run, which pays what the app pays
    /// once after launch, and measures the second.
    static let skipsFirstStream = ProcessInfo.processInfo.environment["EV_FRAMES"] == "stream2"
    static let idles = ProcessInfo.processInfo.environment["EV_FRAMES"] == "idle"
    /// Or the list of sessions scrolls itself, with its machines still
    /// answering their polls under it.
    static let listScrolls = ProcessInfo.processInfo.environment["EV_FRAMES"] == "list"
    static let shared = FrameMeter()

    /// What `measure` counted, as `name frames late lateMs totalMs worstMs
    /// worstAtMs hz`: when in the measurement the worst gap fell, and the
    /// display's rate; empty until a measurement ends.
    private(set) var result = ""

    /// `frames late lateMilliseconds totalMilliseconds worstMilliseconds`.
    private(set) var summary = "0 0 0 0 0"
    @ObservationIgnored private var link: CADisplayLink?
    @ObservationIgnored private var last: CFTimeInterval = 0
    /// The interval the previous frame was given.
    @ObservationIgnored private var lastInterval: CFTimeInterval = 0
    @ObservationIgnored private var frames = 0
    @ObservationIgnored private var late = 0
    @ObservationIgnored private var lateTime = 0.0
    @ObservationIgnored private var total = 0.0
    @ObservationIgnored private var worst = 0.0
    @ObservationIgnored private var worstAt = 0.0
    @ObservationIgnored private var shortest = Double.infinity
    @ObservationIgnored private var longest = 0.0
    @ObservationIgnored private var notes: [(CFTimeInterval, String)] = []
    /// For each late frame while measuring: its gap and what preceded it.
    @ObservationIgnored private var causes: [String] = []

    /// Counts frames while `work` runs and publishes the totals.
    func measure(_ name: String, _ work: () async -> Void) async {
        start()
        let before = (frames, late, lateTime, total)
        worst = 0
        worstAt = 0
        causes = []
        shortest = .infinity
        longest = 0
        await work()
        // a measurement cut short, as by leaving the screen, has no result.
        guard !Task.isCancelled else { return }
        let ms = { (seconds: Double) in Int(seconds * 1000) }
        // the display's rates over the measurement, which set the frame
        // budget: one number, or a range when the display changed its rate.
        let hertz = { (interval: Double) in Int((1 / interval).rounded()) }
        let rate = longest == 0 ? "unavailable"
            : hertz(longest) == hertz(shortest) ? "\(hertz(longest))" : "\(hertz(longest))-\(hertz(shortest))"
        result = "\(name) \(frames - before.0) \(late - before.1) "
            + "\(ms(lateTime - before.2)) \(ms(total - before.3)) \(ms(worst)) \(ms(worstAt - before.3)) \(rate)"
        // then, for each late frame, its gap, when, and what preceded it.
        result += causes.map { " " + $0 }.joined()
        print("FRAMES \(result)")
        fflush(stdout)
    }

    /// How much later than it should a frame came, `gap` after the one
    /// before it, or nil when it was on time. The display allowed
    /// `interval` for the next frame and `previous` for this one; a frame
    /// is judged by the longer, and is late only well over it, since a
    /// callback's own timing wobbles a little.
    nonisolated static func lateness(gap: Double, interval: Double, previous: Double) -> Double? {
        let budget = max(interval, previous)
        return gap > budget * 1.5 ? gap - budget : nil
    }

    /// Says what the app just did, in measurement runs: a late frame is
    /// reported with what was noted shortly before it, which is how a
    /// hitch is traced to its cause.
    static func note(_ what: @autoclosure () -> String) {
        guard enabled else { return }
        shared.notes.append((CACurrentMediaTime(), what()))
        if shared.notes.count > 200 {
            shared.notes.removeFirst(100)
        }
    }

    func start() {
        guard link == nil else { return }
        let link = CADisplayLink(target: self, selector: #selector(tick))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        // common modes, so it keeps counting while a finger scrolls.
        link.add(to: .main, forMode: .common)
        self.link = link
        // the time the app spends inactive is not a gap between its frames.
        NotificationCenter.default.addObserver(
            forName: UIApplication.willResignActiveNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.last = 0 }
        }
    }

    @objc private func tick(_ link: CADisplayLink) {
        // when the callback ran, which is later than the refresh it is for.
        let entered = CACurrentMediaTime()
        let interval = link.targetTimestamp - link.timestamp
        defer { last = link.timestamp }
        // `last` is cleared while the app is inactive, so the gap across
        // that is not counted; a stall in the foreground is, however long.
        guard last > 0, interval > 0 else { return }
        let gap = link.timestamp - last
        shortest = min(shortest, interval)
        longest = max(longest, interval)
        frames += 1
        total += gap
        // a display that speeds up hands out a short interval right after a
        // long one: the gap since the last frame is then the old, longer
        // interval, met on time. judged by the longer of the two.
        let previous = lastInterval
        lastInterval = interval
        if let over = Self.lateness(gap: gap, interval: interval, previous: previous) {
            late += 1
            lateTime += over
            if gap > worst {
                worst = gap
                worstAt = total
            }
            let recent = notes.filter { $0.0 > last - 0.02 && $0.0 <= entered }.map(\.1)
            causes
                .append("\(Int(gap * 1000))ms@\(Int(total * 1000)):" +
                    (recent.isEmpty ? "-" : recent.joined(separator: "+")))
        }
        // published a few times a second: publishing every frame would
        // itself be work on the thread it measures.
        if frames % 20 == 0 {
            summary = "\(frames) \(late) \(Int(lateTime * 1000)) \(Int(total * 1000)) \(Int(worst * 1000))"
        }
    }
}

/// The meter's totals as an element a UI test can read; draws nothing.
struct FrameMeterReadout: View {
    private let meter = FrameMeter.shared

    var body: some View {
        Color.clear
            .frame(width: 1, height: 1)
            .accessibilityElement()
            .accessibilityIdentifier("frame-meter")
            .accessibilityValue(meter.result.isEmpty ? meter.summary : meter.result)
            .onAppear { meter.start() }
    }
}

/// In a measurement run (`EV_FRAMES=scroll`), scrolls a feed back through
/// its history and forth at the pace of a fast flick, counting frames
/// meanwhile. Otherwise it changes nothing.
struct MeasuredScroll: ViewModifier {
    @Binding var position: ScrollPosition
    /// The offset of the feed's end.
    @State private var end: CGFloat = 0

    /// Waits; false when the task was cancelled, as by leaving the screen,
    /// which ends the measurement instead of spinning through its sleeps.
    static func pause(_ seconds: Double) async -> Bool {
        await (try? Task.sleep(for: .seconds(seconds))) != nil
    }

    func body(content: Content) -> some View {
        if FrameMeter.scrollsItself {
            content
                .onScrollGeometryChange(for: CGFloat.self) { $0.contentSize.height - $0.containerSize.height } action: {
                    end = $1
                }
                .task {
                    // the push and the first layout settle first.
                    guard await Self.pause(3) else { return }
                    // the first move from "anchored to the end" to an offset
                    // is a thing only code does, never a finger: it is kept
                    // out of the measurement of scrolling.
                    position.scrollTo(y: max(0, end - 1))
                    guard await Self.pause(1) else { return }
                    await FrameMeter.shared.measure("scroll") {
                        for _ in 0 ..< 5 {
                            for back in [2500.0, 5000, 2500, 0] {
                                // a late frame right here is the start of
                                // a scroll made by code, which a finger
                                // never makes: reported apart.
                                FrameMeter.note("step")
                                withAnimation(.easeInOut(duration: 1)) {
                                    position.scrollTo(y: max(0, end - back))
                                }
                                guard await Self.pause(1.2) else { return }
                            }
                        }
                    }
                }
        } else {
            content
        }
    }
}

/// In a measurement run (`EV_FRAMES=list`), scrolls the list of sessions
/// to its last row and back at the pace of a flick, counting frames
/// meanwhile, while the machines keep answering their polls. Otherwise it
/// changes nothing. A list is moved by its rows' identities: it does not
/// follow a scroll position.
struct MeasuredList<ID: Hashable>: ViewModifier {
    /// The first and the last row, as the list identifies them.
    let ends: () -> (top: ID, bottom: ID)?

    func body(content: Content) -> some View {
        if FrameMeter.listScrolls {
            ScrollViewReader { proxy in
                content.task {
                    // every machine's first answer is in.
                    guard await MeasuredScroll.pause(6), let ends = ends() else { return }
                    await FrameMeter.shared.measure("list") {
                        for _ in 0 ..< 10 {
                            for (row, anchor) in [(ends.bottom, UnitPoint.bottom), (ends.top, .top)] {
                                FrameMeter.note("step")
                                withAnimation(.easeInOut(duration: 1)) {
                                    proxy.scrollTo(row, anchor: anchor)
                                }
                                guard await MeasuredScroll.pause(1.2) else { return }
                            }
                        }
                    }
                }
            }
        } else {
            content
        }
    }
}
