import Foundation

public extension Reply {
    /// The reply a person made: the options chosen, in order, and their own
    /// words without the blanks and newlines around them.
    init(chosen: Set<Int>, note: String) {
        self.init(options: chosen.sorted(), text: note.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    /// Whether it says anything: a note of blanks alone does not. The
    /// question sheet sends only replies that do, so its button and what
    /// it sends follow one rule.
    var answers: Bool {
        !options.isEmpty || !text.isEmpty
    }
}
