import Foundation

/// A run of tool calls as a small model reads it, and what may be kept of
/// its answer. The run is given as the lines a person would see when they
/// open it, so the model has nothing the row does not show.
public struct ToolDigest: Sendable, Equatable {
    /// Names the run for a cache: the same calls, in the same states.
    public let key: String
    /// One line per call, bounded however long the run is.
    public let lines: [String]

    /// The calls a run needs before a sentence says more than its tally.
    public static let least = 3
    /// The lines a model is given: the start of a long run and its end.
    static let most = 24
    /// The characters of one line.
    static let width = 96
    /// The characters of a sentence that still fits a phone's row.
    public static let longest = 64

    /// The key of a run that may have a sentence, without reading its
    /// results: nil for a run still at work, or one too short to need one.
    public static func key(of tools: [ToolItem]) -> String? {
        guard tools.count >= least, let first = tools.first, let last = tools.last,
              !tools.contains(where: \.isRunning)
        else { return nil }
        return "\(first.call.id)-\(last.call.id)-\(tools.count)"
    }

    public init(key: String, lines: [String]) {
        self.key = key
        self.lines = lines
    }

    /// Reads every call's result, which can be large: not for a view's body.
    public init?(_ tools: [ToolItem]) {
        guard let key = Self.key(of: tools) else { return nil }
        self.key = key
        var all: [String] = []
        for tool in tools {
            let line = Self.line(tool)
            // the same call again and again reads once.
            if all.last != line {
                all.append(line)
            }
        }
        if all.count > Self.most {
            let half = Self.most / 2
            all = Array(all.prefix(half)) + ["(\(all.count - Self.most) more)"] + Array(all.suffix(half))
        }
        lines = all
    }

    /// What the model is asked to do with `prompt`.
    public static let instructions = """
    You label what a coding agent just did. You get its tool calls, one per line, oldest first. \
    Answer with one short phrase in past tense that says what the work was for, like a commit subject: \
    start with a verb, at most 8 words, no period, no quotes, no counts. \
    Name the one file, command or thing that matters most. \
    If a call failed and a later one passed, say what was fixed. Use only what the lines say.
    """

    public var prompt: String {
        lines.joined(separator: "\n")
    }

    /// The model's answer as a row may show it, or nil when it is not a
    /// phrase: empty, several sentences, a refusal, or too long to fit.
    public static func clean(_ raw: String) -> String? {
        guard var text = raw.split(whereSeparator: \.isNewline).first.map(String.init) else { return nil }
        text = text.trimmingCharacters(in: .whitespaces)
        text = text.trimmingCharacters(in: CharacterSet(charactersIn: "\"'“”*`"))
        while let last = text.last, ".!:;, ".contains(last) {
            text.removeLast()
        }
        let lower = text.lowercased()
        let refusal = ["i can", "i'm ", "i am ", "sorry", "as an ai", "unable to"].contains { lower.hasPrefix($0) }
        guard text.count >= 8, text.count <= longest, text.contains(" "), !refusal, !text.contains(". ")
        else { return nil }
        return text.sentenceCased
    }

    /// Whether `phrase` names something the run acted on: a word of four
    /// letters or more that is in what the calls were given, their verbs
    /// aside. "Checked code changes" names nothing and could be said of
    /// any run, which is less than the tally it would replace.
    public func names(_ phrase: String) -> Bool {
        // each line without its verb: what the call acted on.
        let subjects = lines
            .map { $0.split(separator: " ", maxSplits: 1).dropFirst().joined() }
            .joined(separator: "\n")
            .lowercased()
        return phrase.lowercased()
            .split { !$0.isLetter && !$0.isNumber && $0 != "_" }
            .contains { $0.count >= 4 && subjects.contains($0) }
    }

    private static func line(_ tool: ToolItem) -> String {
        let shown = ToolPresentation(tool)
        var subject = shown.subject
        // a path says enough with its last two parts.
        if ["read_file", "write_file", "edit_file"].contains(tool.call.name) {
            subject = subject.split(separator: "/").suffix(2).joined(separator: "/")
        }
        var line = subject.isEmpty ? shown.verb : "\(shown.verb) \(subject)"
        if line.count > width {
            line = line.prefix(width - 1) + "…"
        }
        if tool.failed || tool.interrupted {
            line += " (failed)"
        } else if let code = shown.outcome.exitCode, code != 0 {
            line += " (exit \(code))"
        }
        return line
    }
}
