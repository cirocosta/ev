@testable import ev
import Foundation
import Testing

/// What the Actions log shows, made once per segment (#1506): the same
/// text and line breaks as before, the focus a few lines above the first
/// error, and every error line colored.
struct LogLinesTests {
    /// The text before #1506: the focused lines joined, then each line with
    /// its break, as the view drew it.
    private func drawn(_ text: String, whole: Bool) -> (Int, String) {
        let lines = text.split(separator: "\n", omittingEmptySubsequences: false)
        guard !whole, let first = lines.firstIndex(where: { $0.contains("##[error]") }) else {
            return (0, lines.map { $0 + "\n" }.joined())
        }
        let start = max(0, first - 6)
        return (start, lines[start...].map { $0 + "\n" }.joined())
    }

    private func check(_ text: String) {
        let made = LogLines(text)
        let (hidden, focused) = drawn(text, whole: false)
        #expect(made.hidden == hidden)
        #expect(String(made.focused.characters) == focused)
        #expect(String(made.whole.characters) == drawn(text, whole: true).1)
    }

    @Test func itShowsWhatTheLogShowedBefore() {
        let long = (1 ... 20).map { "step \($0)" }
        check("")
        check("\n\nplain\n\n")
        check("café\r\nwarning…\r\n")
        check("e\u{301} and 🇨🇦\nlast\r")
        check("##[warning]a warning stays plain\n")
        check("prepare\r\n##[er\u{200D}ror]encoded\n")
        check(long.joined(separator: "\n"))
        check((long + ["##[error]boom"] + long).joined(separator: "\n"))
        check((["", ""] + long + ["##[error]one", "x", "##[error]two", ""]).joined(separator: "\n"))
        check(["a", "##[error]early", "b"].joined(separator: "\n"))
        check(["##[error]first line", "b"].joined(separator: "\n"))
    }

    @Test func everyErrorLineIsColoredAndNoOther() {
        let made = LogLines(["ok", "##[error]one", "fine", "##[error]two"].joined(separator: "\n"))
        let colored = made.whole.runs.filter { $0.foregroundColor != nil }
            .map { String(made.whole[$0.range].characters) }
        #expect(colored == ["##[error]one\n", "##[error]two\n"])
    }
}
