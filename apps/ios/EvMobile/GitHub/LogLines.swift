import EvKit
import Foundation
import SwiftUI

/// A log segment made ready to show: split once, its error lines colored,
/// and the view from a few lines above the first error found, all when the
/// segment arrives rather than each time the page is drawn (#1506).
struct LogLines: Sendable {
    /// Every line, as the whole-log toggle shows it.
    let whole: AttributedString
    /// From a few lines above the first error; the whole log when no line
    /// has one.
    let focused: AttributedString
    /// How many lines `focused` leaves out.
    let hidden: Int

    /// The lines shown above the first error, for context.
    static let context = 6
    private static let errorMarker = "##[error]"

    init(_ text: String) {
        // preserve canonical marker matching in logs with non-ASCII text.
        let hasMarker = text.range(of: Self.errorMarker, options: .literal) != nil
            || (text.utf8.contains { $0 >= 0x80 } && text.contains(Self.errorMarker))
        if !hasMarker {
            // splitting and rejoining a plain segment adds one final break.
            let plain = AttributedString(text + "\n")
            whole = plain
            focused = plain
            hidden = 0
            return
        }
        var whole = AttributedString()
        var firstError: Int?
        var starts: [AttributedString.Index] = []
        for (n, line) in text.split(separator: "\n", omittingEmptySubsequences: false).enumerated() {
            starts.append(whole.endIndex)
            var part = AttributedString(line + "\n")
            if line.contains(Self.errorMarker) {
                firstError = firstError ?? n
                part.foregroundColor = Theme.failed
                part.font = .caption2.monospaced().bold()
            }
            whole.append(part)
        }
        self.whole = whole
        guard let firstError, firstError > 0 else {
            focused = whole
            hidden = 0
            return
        }
        let start = max(0, firstError - Self.context)
        hidden = start
        focused = AttributedString(whole[starts[start]...])
    }

    /// Which answer of which log these were made from: the accepted
    /// answer, not the request for it, so a page still loading leaves the
    /// text on screen as it is, and two answers alike in their bounds are
    /// told apart.
    struct Key: Hashable {
        var job: GitHub.JobKey?
        var accepted: Int
    }
}

/// Makes each accepted log segment ready once, away from the main actor,
/// and gives it to the page while that segment is still the one shown.
@MainActor @Observable
final class LogPreparer {
    private var ready: (key: LogLines.Key, lines: LogLines)?
    /// The latest call of `prepare`: only it may publish.
    @ObservationIgnored private var ticket = 0
    @ObservationIgnored private let make: @Sendable (String) async -> LogLines

    init(make: @escaping @Sendable (String) async -> LogLines = { text in
        await Task.detached(priority: .userInitiated) { LogLines(text) }.value
    }) {
        self.make = make
    }

    /// The segment `log` shows, if it shows one.
    static func key(_ log: GitHub.LogModel) -> LogLines.Key? {
        guard case .readable = log.state else { return nil }
        return LogLines.Key(job: log.selected, accepted: log.accepted)
    }

    /// The lines of the segment `log` shows, once made ready.
    func lines(for log: GitHub.LogModel) -> LogLines? {
        guard let key = Self.key(log), let ready, ready.key == key else { return nil }
        return ready.lines
    }

    /// Makes the segment `log` shows ready. Each call takes the slot: one
    /// made ready for a segment no longer shown, done later, is dropped,
    /// even when the one shown now was ready already.
    func prepare(_ log: GitHub.LogModel) async {
        ticket += 1
        let mine = ticket
        guard let key = Self.key(log), ready?.key != key, case let .readable(segment) = log.state else { return }
        let made = await make(segment.text)
        guard ticket == mine else { return }
        ready = (key, made)
    }
}
