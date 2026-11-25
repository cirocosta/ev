import EvKit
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

    init(_ text: String) {
        var whole = AttributedString()
        var firstError: Int?
        var starts: [AttributedString.Index] = []
        for (n, line) in text.split(separator: "\n", omittingEmptySubsequences: false).enumerated() {
            starts.append(whole.endIndex)
            var part = AttributedString(line + "\n")
            if line.contains("##[error]") {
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

    /// Which segment of which log these were made from: a segment made
    /// ready late, after another was chosen, is not shown.
    struct Key: Hashable {
        var job: GitHub.JobKey?
        var generation: Int
        var offset: Int
        var end: Int
    }
}
