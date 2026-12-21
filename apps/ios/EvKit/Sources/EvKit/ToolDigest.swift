import Foundation

/// A run of tool calls as a small model reads it, and what may be kept of
/// its answer.
///
/// Tried against Apple's on-device model on real runs: given only the
/// calls, it names nothing ("Checked the code for errors") or repeats a
/// line; given also what the agent said right after the run, it says what
/// the run was for ("Found the machine page", "Reviewed the PR and
/// suggested a regression test"). So a run is put into words once
/// something follows it, and the agent's own words go with the calls.
public struct ToolDigest: Sendable, Equatable {
    /// Names the run for a cache: the same calls, in the same states.
    public let key: String
    /// The calls worth a line, bounded however long the run is.
    public let lines: [String]
    /// What the agent said right after the run; empty when what follows
    /// is not its words.
    public let after: String
    /// Names the prompt: a phrase kept under `key` answers for this run
    /// only when it was made from the same one.
    public let fingerprint: String

    /// The calls a run needs before a sentence says more than its tally.
    public static let least = 3
    /// The lines a model is given: the start of a long run and its end.
    static let most = 10
    /// The characters of one line.
    static let width = 70
    /// The characters kept of what the agent said.
    static let said = 400
    /// The characters of a sentence that still fits a phone's row.
    public static let longest = 64

    /// The key of a run that may have a sentence, without reading its
    /// results: nil for a run still at work, one too short to need one,
    /// or one nothing follows yet (`after` nil), whose account is still
    /// to come. `record` is the journal record of the agent's words that
    /// follow, 0 when what follows is not its words: the phrase is made
    /// from those words too, so a run that another record follows, as
    /// after a reset or a resume, is another run. The record's number
    /// stands for the words; a reply of any length is not hashed here.
    ///
    /// `scope` names the server and the session: a fork copies its
    /// source's call ids, and its own results for them, and two servers
    /// can hand out the same ids.
    ///
    /// Nil too for narrated, failed, interrupted, or unresolved work.
    public static func key(of tools: [ToolItem], after: String?, record: UInt64 = 0, scope: String) -> String? {
        guard after != nil, tools.count >= least, let first = tools.first,
              let last = tools.last,
              tools.allSatisfy(Self.canSummarize)
        else { return nil }
        let run = "\(scope) \(first.call.id)-\(last.call.id)-\(tools.count)"
        return record == 0 ? run : "\(run)@\(record)"
    }

    private static func canSummarize(_ tool: ToolItem) -> Bool {
        guard !tool.isRunning, tool.preamble == nil, !tool.failed, !tool.interrupted,
              !tool.skipped, tool.approved != false
        else { return false }
        let status = tool.status
        if status.isBackground || status.exitCode.map({ $0 != 0 }) == true {
            return false
        }
        if tool.call.name == "experiment" {
            return status.exitCode == 0
        }
        guard tool.call.name == "shell" else { return true }
        let action = tool.call.arguments["action"]?.string ?? ""
        // A command or poll returning without an exit code does not prove it completed.
        return action == "list" || action == "stop" || status.exitCode == 0
    }

    public init(key: String, lines: [String], after: String = "") {
        self.key = key
        self.lines = lines
        self.after = after
        fingerprint = Self.fingerprint(Self.prompt(lines, after))
    }

    /// Reads every call's result, which can be large: not for a view's body.
    public init?(_ tools: [ToolItem], after: String?, record: UInt64 = 0, scope: String) {
        guard let key = Self.key(of: tools, after: after, record: record, scope: scope) else { return nil }
        self.key = key
        var all: [String] = []
        for tool in tools {
            // the same call again and again reads once.
            if let line = Self.line(tool), all.last != line {
                all.append(line)
            }
        }
        if all.count > Self.most {
            all = Array(all.prefix(Self.most / 2)) + Array(all.suffix(Self.most / 2))
        }
        lines = all
        let words = (after ?? "").split(whereSeparator: \.isWhitespace).joined(separator: " ")
        self.after = String(words.prefix(Self.said))
        fingerprint = Self.fingerprint(Self.prompt(lines, self.after))
    }

    /// FNV-1a of the prompt's bytes: the same on every launch, as a
    /// phrase kept on disk is checked against it.
    static func fingerprint(_ prompt: String) -> String {
        let hash = prompt.utf8.reduce(UInt64(0xCBF2_9CE4_8422_2325)) { ($0 ^ UInt64($1)) &* 0x100_0000_01B3 }
        return String(hash, radix: 16)
    }

    /// What the model is asked to do with `prompt`. The examples have the
    /// prompt's own shape: a small model follows a shape more readily
    /// than a rule.
    public static let instructions = """
    You name what a coding agent did in one run of tool calls. You get the calls, oldest first, and what the \
    agent said right after them.
    Answer with one phrase of 3 to 7 words: past tense, starting with a verb, saying what the run found, \
    changed or checked. Take it from what the agent said when that is there, and name the main file, pull \
    request or thing. Use the past tense (Found, Added, Fixed, Reviewed, Checked, Opened), never a command \
    (not "Add", not "Require"). Say only what the text says happened: do not say merged, fixed or passed \
    unless it says so. No period, no quotes, no backticks, no count of calls.

    Example.

    Calls:
    Ran git status --short
    Read SessionDetail/FeedRows.swift
    Searched ToolSummary

    What the agent said afterwards: The tally comes from ToolSummary.describe in ToolPresentation.swift; \
    the row only shows it. I'll add the phrase there.

    Answer: Found where the tally is built

    Example.

    Calls:
    Edited src/pair.rs
    Ran cargo test -p ev-cli pair
    Edited src/pair.rs
    Ran cargo test -p ev-cli pair

    What the agent said afterwards: (nothing)

    Answer: Edited and reran pair tests
    """

    public var prompt: String {
        Self.prompt(lines, after)
    }

    private static func prompt(_ lines: [String], _ after: String) -> String {
        (["Calls:"] + lines + ["", "What the agent said afterwards: " + (after.isEmpty ? "(nothing)" : after), ""]
            + ["Answer:"]).joined(separator: "\n")
    }

    /// The model's answer as a row may show it, or nil when it is not a
    /// phrase: empty, several sentences, a refusal, or too long to fit.
    public static func clean(_ raw: String) -> String? {
        guard var text = raw.split(whereSeparator: \.isNewline).first.map(String.init) else { return nil }
        // the marks of code mean nothing in a row of plain words.
        text = text.replacingOccurrences(of: "`", with: "").trimmingCharacters(in: .whitespaces)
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

    /// Whether `phrase` names something of the run: a word of four letters
    /// or more that is in what the calls acted on, their verbs aside, or
    /// in what the agent said. "Checked code changes" names nothing and
    /// could be said of any run, which is less than the tally it replaces.
    public func names(_ phrase: String) -> Bool {
        // each line without its verb: what the call acted on.
        let subjects = (lines.map { $0.split(separator: " ", maxSplits: 1).dropFirst().joined() } + [after])
            .joined(separator: "\n")
            .lowercased()
        return phrase.lowercased()
            .split { !$0.isLetter && !$0.isNumber && $0 != "_" }
            .contains { $0.count >= 4 && subjects.contains($0) }
    }

    /// A call as one line, or nil for one that says nothing of the work:
    /// a plan kept, a command looked in on, the agent's own bookkeeping.
    private static func line(_ tool: ToolItem) -> String? {
        let name = tool.call.name
        let action = tool.call.arguments["action"]?.string ?? ""
        if ["plan", "codemode", "memory"].contains(name) || name.hasPrefix("session_")
            || (name == "shell" && ["poll", "stop", "list"].contains(action))
        {
            return nil
        }
        let shown = ToolPresentation(tool)
        var subject = shown.subject
        if ["read_file", "write_file", "edit_file"].contains(name) {
            // a path says enough with its last two parts.
            subject = subject.split(separator: "/").suffix(2).joined(separator: "/")
        } else if name == "shell" {
            subject = command(subject)
        }
        let line = subject.isEmpty ? shown.verb : "\(shown.verb) \(subject)"
        return line.count > width ? line.prefix(width - 1) + "…" : line
    }

    /// The first command of a shell line and its first words: a pipeline
    /// of five commands is noise to a small model, and its first is
    /// nearly always what it was run for.
    static func command(_ line: String) -> String {
        var first = line[...]
        for mark in [";", "&&", "|"] {
            if let range = first.range(of: mark, options: .literal) {
                first = first[..<range.lowerBound]
            }
        }
        return first.split(separator: " ", maxSplits: 6).prefix(6).joined(separator: " ")
    }
}
